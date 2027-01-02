// SPDX-License-Identifier: GPL-2.0-or-later
//! Tasks that sleep and wake each other.

use core::sync::atomic::{
    AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use smp_locks::memory::Real;
use smp_scheduling::Calls;
use smp_scheduling::waiters::Waiters;
use smp_scheduling::way::{NotesTooLate, NothingWaitsForLeft, OneQueue, Way};

use super::meeting::{ENOUGH, Edge, MOST_ROUNDS, Meeting, NO_ANSWER_US};
use super::{LIMIT_US, Tries, counts};
use crate::tasks::{self, NO_END, QueueLock, Sharing, Watched};
use crate::{apic, cpu, run, wake};

pub fn all(tries: &mut Tries) {
    for cpus in counts() {
        for pairs in [1, cpus, 16].into_iter().skip(usize::from(cpus == 1)) {
            in_turns::<Watched<OneQueue>>(tries, cpus, pairs, NO_END);
            // With a CPU for each task no turn is over.
            if 2 * pairs > cpus {
                in_turns::<Watched<OneQueue>>(tries, cpus, pairs, 50);
            }
        }
    }
    for cpus in counts().filter(|cpus| *cpus > 1) {
        for sleepers in [1, cpus - 1].into_iter().take(cpus - 1) {
            waker_goes_on::<Watched<OneQueue>>(tries, cpus, sleepers, false);
            waker_goes_on::<Watched<NotesTooLate>>(tries, cpus, sleepers, true);
        }
        for waits in [Waits::LooksFirst, Waits::NotesFirst, Waits::BehindLock] {
            for pairs in [1, cpus / 2].into_iter().take(cpus / 2) {
                looks_and_notes(tries, cpus, pairs, waits);
            }
        }
        stack_in_use::<Watched<OneQueue>>(tries, cpus, false);
        if cpu::is_emulated() {
            stack_in_use::<Watched<NothingWaitsForLeft>>(tries, cpus, true);
        }
    }
    if wake::there() > 2 {
        for ends in [false, true] {
            gives_up::<Watched<OneQueue>>(tries, ends);
        }
    }
}

/// In each pair one task wakes the other one and sleeps. Each wakeup has to end one sleep: with one that
/// is lost both sleep for good, and with one too many a task finds the number of the round before. If turns
/// have an end, some of them end after a task has woken the other one and before it sleeps.
pub fn in_turns<W: Sharing>(tries: &mut Tries, cpus: usize, pairs: usize, turn_us: u64) {
    const ROUNDS: u64 = 200;

    let rounds = [const { AtomicU64::new(0) }; tasks::TASKS];
    let wrong = AtomicU64::new(0);
    let cut_off = turn_us != NO_END;
    let before = apic::sent_count();
    let ran = tasks::on::<W>(cpus, 2 * pairs, "in_turns", LIMIT_US, turn_us, &|task| {
        let other = task ^ 1;
        let begins = task < other;
        for round in 1..=ROUNDS {
            if !begins {
                tasks::sleep::<W>();
            }
            let seen = rounds[other].load(Relaxed);
            let expected = if begins { round - 1 } else { round };
            wrong.fetch_add(u64::from(seen != expected), Relaxed);
            rounds[task].store(round, Relaxed);
            tasks::wake::<W>(other);
            if cut_off && round % 16 == 0 {
                // The timer can come late. And it ends no turn if the other one runs elsewhere by now.
                let cuts = tasks::cuts_of(task);
                let end = cpu::now() + apic::from_us(20 * turn_us);
                while tasks::cuts_of(task) == cuts && cpu::now() < end {
                    core::hint::spin_loop();
                }
            }
            if begins {
                tasks::sleep::<W>();
            }
        }
    });
    let wrong = wrong.into_inner();
    print!(
        "IN_TURNS way={} cpus={cpus} pairs={pairs} cut_off={cut_off} ended={} wakeups={} cuts={} turns={} \
         moves={} halts={} messages={} wrong={wrong}",
        W::NAME,
        ran.ended,
        2 * ROUNDS * pairs as u64,
        ran.cuts,
        ran.turns,
        ran.moves,
        ran.halts,
        apic::sent_count() - before,
    );
    tries.ends(ran.ended == 2 * pairs && (ran.cuts > 0) == cut_off && wrong == 0);
}

/// One task wakes one or more others and keeps its CPU until all of them have answered, and each of those
/// keeps its own until the next round. All other CPUs but so many have a task that does not end. So each
/// task that was woken needs a CPU that has nothing to do and halts, or is about to. If nobody calls it the
/// task lies in the queue: whoever waits for the answer sees that after a while, as a CPU halts that was
/// not called since, and calls all. If there is no such CPU the answer is only late. Nobody is called then, so if
/// a message was lost the time runs out. Of the latest answer it is printed how long one of the CPUs did not
/// get on meanwhile. If that is much shorter, the machine underneath was not the reason.
///
/// The moment that counts is short: where the CPU notes that it halts. A wakeup that needs a message came
/// after it. The first wakeup of each round is steered there.
pub fn waker_goes_on<W: Sharing>(
    tries: &mut Tries,
    cpus: usize,
    sleepers: usize,
    lies_expected: bool,
) {
    /// On one machine they took between 1 and 13 s, and what hangs must not look like what is slow.
    const ENOUGH_US: u64 = 5_000_000;
    /// But what this has to find is rare: once in 10,000 rounds in one kernel where messages were missing. The
    /// try that has to go wrong needed up to 4072 rounds for that.
    const LEAST_ROUNDS: u64 = 5000;

    let most = MOST_ROUNDS;
    let meeting = Meeting::new();
    let answered = [const { AtomicU64::new(0) }; cpu::MOST];
    let answered = &answered[..sleepers];
    let all_answered = |round| answered.iter().all(|last| last.load(Acquire) == round);
    let steps = [const { AtomicU64::new(0) }; cpu::MOST];
    let [asked, rounds, needed, lay, late] = [const { AtomicU64::new(0) }; 5];
    let [latest, its_step] = [const { AtomicU64::new(0) }; 2];
    let before = apic::sent_count();
    tasks::on::<W>(cpus, cpus, "waker_goes_on", LIMIT_US, NO_END, &|task| {
        if task > sleepers {
            while !all_answered(most) {
                core::hint::spin_loop();
            }
            return;
        }
        if task > 0 {
            loop {
                tasks::sleep::<W>();
                let round = asked.load(Acquire);
                steps[task].store(tasks::longest_step(), Relaxed);
                answered[task - 1].store(round, Release);
                if round == most {
                    // Like in the other rounds. Otherwise this CPU halts, and nobody has called it, while
                    // another answer is only late.
                    while !all_answered(most) {
                        core::hint::spin_loop();
                    }
                    return;
                }
                meeting.follows_and(round, tasks::gets_on);
            }
        }
        let mut edge = Edge::new();
        let first_round = cpu::now();
        for round in 1.. {
            let so_far = needed.load(Relaxed);
            // Whatever comes out of the last one.
            let is_enough = !lies_expected
                && round >= LEAST_ROUNDS
                && cpu::now().saturating_sub(first_round) > apic::from_us(ENOUGH_US)
                && [so_far, so_far + 1]
                    .iter()
                    .all(|needed| on_both_sides(round, *needed));
            let is_last = round == most || is_enough || lay.load(Relaxed) == ENOUGH;
            let round = if is_last { most } else { round };
            asked.store(round, Release);
            let mut first_needs_message = false;
            for sleeper in 1..=sleepers {
                tasks::wake_and::<W>(sleeper, |calls| {
                    first_needs_message |= sleeper == 1 && !calls.is_empty();
                });
            }
            needed.fetch_add(u64::from(first_needs_message), Relaxed);

            let begin = cpu::now();
            let [mut is_late, mut has_called_all] = [false; 2];
            tasks::longest_step();
            let mut looks = 0;
            while !all_answered(round) {
                looks += 1;
                run::looked(round, looks);
                if !has_called_all && cpu::now().saturating_sub(begin) > apic::from_us(NO_ANSWER_US)
                {
                    // And still no answer: this CPU can have been away since it looked for that.
                    if (0..cpus).any(tasks::halts_uncalled) && !all_answered(round) {
                        has_called_all = true;
                        lay.fetch_add(1, Relaxed);
                        tasks::call_all_others();
                    } else if !is_late {
                        is_late = true;
                        late.fetch_add(1, Relaxed);
                    }
                }
                tasks::gets_on();
                core::hint::spin_loop();
            }
            let time = cpu::now().saturating_sub(begin);
            if time > latest.load(Relaxed) {
                latest.store(time, Relaxed);
                steps[0].store(tasks::longest_step(), Relaxed);
                let steps = steps.iter().map(|step| step.load(Relaxed));
                its_step.store(steps.max().unwrap_or(0), Relaxed);
            }
            rounds.fetch_add(1, Relaxed);
            if is_last {
                return;
            }
            edge.came(first_needs_message);
            meeting.leads(round, edge.near(round));
        }
    });
    let messages = apic::sent_count() - before;
    let [rounds, needed, lay, late] = [rounds, needed, lay, late].map(AtomicU64::into_inner);
    let [latest, its_step] = [latest, its_step].map(|time| apic::to_us(time.into_inner()));
    print!(
        "WAKER_GOES_ON way={} noted={:?} cpus={cpus} sleepers={sleepers} rounds={rounds} \
         needed_a_message={needed} messages={messages} lay_in_queue={lay} late={late} latest_us={latest} \
         a_cpu_did_not_get_on_for_us={its_step}",
        W::NAME,
        W::Way::NOTED,
    );
    tries.may_last = true;
    tries.ends(if lies_expected {
        lay >= ENOUGH
    } else {
        // With one sleeper no message is sent that nobody needs. Besides these there is at most one for each
        // task that begins, and one to each other CPU at the end. At the beginning one is mostly enough for
        // each other CPU, but one that has halted again by then is called once more. With more sleepers the
        // others need some too.
        let no_others = sleepers > 1 || messages < needed + 2 * cpus as u64;
        lay == 0 && on_both_sides(rounds, needed) && no_others
    });
}

/// A task wakes a second one and gives up at once. Its CPU takes the second one itself, and the first one is
/// ready again. For that a third CPU is called, and the message comes out of `left`, as the old stack has to be
/// left first. Mostly nothing is lost without it: the CPU that was called for the second task finds the
/// first one. But the third one counts as called from then on, and nobody calls it again. So as soon as
/// it halts again, it gets a task to which the two others do not come.
///
/// If `ends`, a task wakes the second one and ends, and the first one waits for that end. Then `left` wakes the
/// first one, in all ways, and that is the same for the third CPU.
///
/// For three CPUs: with more another one that halts would do.
pub fn gives_up<W: Sharing>(tries: &mut Tries, ends: bool) {
    const CPUS: usize = 3;
    const ROUNDS: u64 = 200;
    const FIRST: usize = 0;
    const SECOND: usize = 1;
    const THIRD: usize = 2;
    const ENDS: usize = 3;

    let count = if ends { 4 } else { 3 };
    // Of the second and the third task: the last round in which they ran.
    let [second, third, over, its_cpu] = [const { AtomicU64::new(0) }; 4];
    let [rounds, needed, lay, late, latest] = [const { AtomicU64::new(0) }; 5];
    let others_halt = || {
        let own = cpu::this().number();
        (0..CPUS).all(|cpu| cpu == own || tasks::halts(cpu))
    };
    let ran = tasks::on::<W>(CPUS, count, "gives_up", LIMIT_US, NO_END, &|task| {
        if task == ENDS {
            while !others_halt() {
                core::hint::spin_loop();
            }
            tasks::wake::<W>(SECOND);
            return;
        }
        if task != FIRST {
            for round in 1.. {
                tasks::sleep::<W>();
                if over.load(Acquire) == u64::MAX {
                    return;
                }
                if task == THIRD {
                    third.store(round, Release);
                    continue;
                }
                its_cpu.store(cpu::this().number() as u64, Relaxed);
                second.store(round, Release);
                while over.load(Acquire) < round {
                    core::hint::spin_loop();
                }
            }
        }
        for round in 1..=ROUNDS {
            let by_left = if ends {
                tasks::claim_at_the_end::<W>(ENDS) > 0
            } else {
                while !others_halt() {
                    core::hint::spin_loop();
                }
                let before = cpu::this().number();
                tasks::wake::<W>(SECOND);
                tasks::give_up::<W>();
                // Otherwise the CPU that was called was faster, and there was nothing to put back.
                cpu::this().number() != before
            };
            while second.load(Acquire) < round {
                core::hint::spin_loop();
            }
            let own = cpu::this().number();
            needed.fetch_add(u64::from(by_left), Relaxed);
            let its = its_cpu.load(Relaxed) as usize;
            let other = (0..CPUS).find(|cpu| ![own, its].contains(cpu)).unwrap();
            while !tasks::halts(other) {
                core::hint::spin_loop();
            }

            let begin = cpu::now();
            tasks::wake::<W>(THIRD);
            let mut is_late = false;
            while third.load(Acquire) < round {
                if !is_late && cpu::now().saturating_sub(begin) > apic::from_us(NO_ANSWER_US) {
                    // And still no answer, as in `waker_goes_on`: after it that CPU halts again.
                    if tasks::halts_uncalled(other) && third.load(Acquire) < round {
                        lay.fetch_add(1, Relaxed);
                        break;
                    }
                    is_late = true;
                    late.fetch_add(1, Relaxed);
                }
                core::hint::spin_loop();
            }
            latest.fetch_max(cpu::now().saturating_sub(begin), Relaxed);
            rounds.fetch_add(1, Relaxed);
            over.store(round, Release);
            // The second one sleeps now, and its CPU takes what has lain there.
            while third.load(Acquire) < round {
                core::hint::spin_loop();
            }
            if lay.load(Relaxed) == ENOUGH || round == ROUNDS {
                break;
            }
            if ends {
                tasks::start_claimed::<W>(ENDS, 1);
            }
        }
        if ends {
            tasks::act::<W>(|me| me.give_back(ENDS));
        }
        while !others_halt() {
            core::hint::spin_loop();
        }
        over.store(u64::MAX, Release);
        tasks::wake::<W>(SECOND);
        tasks::wake::<W>(THIRD);
    });
    let [rounds, needed, lay, late] = [rounds, needed, lay, late].map(AtomicU64::into_inner);
    print!(
        "GIVES_UP way={} ends={ends} cpus={CPUS} ended={} rounds={rounds} {}_by_left={needed} \
         lay_in_queue={lay} late={late} latest_us={}",
        W::NAME,
        ran.ended,
        if ends { "woken" } else { "put_back" },
        apic::to_us(latest.into_inner()),
    );
    // Otherwise nothing was tried.
    let often_enough = needed >= rounds / 10;
    tries.ends(ran.ended == count && often_enough && lay == 0);
}

/// Whether enough of the rounds were on each side of the edge. Otherwise nothing was tried.
fn on_both_sides(rounds: u64, needed: u64) -> bool {
    rounds >= 100 && (rounds / 10..rounds - rounds / 10).contains(&needed)
}

/// How a task waits for something that another one makes ready.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Waits {
    /// It looks, then notes that it waits, then sleeps.
    LooksFirst,
    /// It notes that it waits, then looks, then sleeps or takes the note back.
    NotesFirst,
    /// It looks and notes behind the lock of the list.
    BehindLock,
}

pub type List = Waiters<Real, QueueLock, { cpu::MOST }>;

impl Waits {
    /// Everything up to the sleep.
    pub fn has_to_sleep(self, list: &List, is_ready: impl Fn() -> bool) -> bool {
        let mut sleeps = false;
        match self {
            Waits::LooksFirst => {
                sleeps = !is_ready();
                if sleeps {
                    tasks::act::<OneQueue>(|me| {
                        list.enter(me);
                        Calls::NOBODY
                    });
                }
            }
            Waits::NotesFirst => tasks::act::<OneQueue>(|me| {
                list.enter(me);
                // Whoever has taken it out of the list wakes it, and that has to be used up.
                sleeps = !is_ready() || !list.leave(me);
                Calls::NOBODY
            }),
            Waits::BehindLock => tasks::act::<OneQueue>(|me| {
                sleeps = list.enter_unless(me, is_ready);
                Calls::NOBODY
            }),
        }
        sleeps
    }
}

/// In each pair one task waits for what the other one makes ready, in a list of its own. The other one
/// steers close to the moment at which the first one looks: earlier if it had to wait, later if it found
/// what it waits for. If no answer comes, nobody was called for it and the CPU on which it slept halts, the
/// wakeup was lost. Then it wakes once more, and that finds the task in the list.
fn looks_and_notes(tries: &mut Tries, cpus: usize, pairs: usize, waits: Waits) {
    if !tries.may_run::<OneQueue>() {
        return;
    }
    #[repr(align(128))]
    struct Pair {
        list: List,
        ready: AtomicU64,
        /// Twice the number of the round, and 1 more if the first one had to wait in it.
        answered: AtomicU64,
        meeting: Meeting,
    }

    /// On few CPUs all rounds took 15 s once, without a single answer that was late.
    const ENOUGH_US: u64 = 1_000_000;
    /// Of all pairs together. The one that has to go wrong goes on until it has, for which it needed 868 at
    /// most.
    const LEAST_ROUNDS: u64 = 4000;

    let loses = waits == Waits::LooksFirst;
    let most = MOST_ROUNDS;
    let first_round = cpu::now();
    let all = [const {
        Pair {
            list: List::NEW,
            ready: AtomicU64::new(0),
            answered: AtomicU64::new(0),
            meeting: Meeting::new(),
        }
    }; cpu::MOST / 2];
    let [rounds, waited, lost, late] = [const { AtomicU64::new(0) }; 4];

    let waiting = |pair: &Pair| {
        for round in 1.. {
            let is_ready = || pair.ready.load(Acquire) >= round;
            let sleeps = waits.has_to_sleep(&pair.list, is_ready);
            if sleeps {
                tasks::sleep::<OneQueue>();
            }
            let ready = pair.ready.load(Acquire);
            pair.answered.store(2 * round + u64::from(sleeps), Release);
            if ready == u64::MAX {
                return;
            }
            pair.meeting.follows(round);
        }
    };
    let making = |pair: &Pair, waiting: usize| {
        let mut edge = Edge::new();
        for round in 1.. {
            let is_enough = !loses
                && rounds.load(Relaxed) >= LEAST_ROUNDS
                && cpu::now().saturating_sub(first_round) > apic::from_us(ENOUGH_US);
            let is_last = round == most || is_enough || lost.load(Relaxed) >= ENOUGH;
            pair.ready
                .store(if is_last { u64::MAX } else { round }, Release);
            let mut nobody_called = false;
            tasks::act::<OneQueue>(|me| {
                let calls = pair.list.wake_first(me);
                nobody_called = calls.is_empty();
                calls
            });
            let begin = cpu::now();
            let [mut is_late, mut is_lost] = [false; 2];
            let has_answered = || pair.answered.load(Acquire) >= 2 * round;
            while !has_answered() {
                if !is_lost && cpu::now().saturating_sub(begin) > apic::from_us(NO_ANSWER_US) {
                    // And still no answer, as in `waker_goes_on`: after the last round its CPU halts.
                    let halts = || tasks::halts_uncalled(tasks::cpu_of(waiting));
                    if nobody_called && halts() && !has_answered() {
                        is_lost = true;
                        lost.fetch_add(1, Relaxed);
                        tasks::act::<OneQueue>(|me| pair.list.wake_first(me));
                    } else if !is_late {
                        is_late = true;
                        late.fetch_add(1, Relaxed);
                    }
                }
                core::hint::spin_loop();
            }
            // The next answer comes only after the next round has begun.
            let had_to_wait = pair.answered.load(Relaxed) % 2 == 1;
            waited.fetch_add(u64::from(had_to_wait), Relaxed);
            rounds.fetch_add(1, Relaxed);
            if is_last {
                return;
            }
            edge.came(had_to_wait);
            pair.meeting.leads(round, edge.near(round));
        }
    };
    let name = "looks_and_notes";
    let ran = tasks::on::<OneQueue>(cpus, 2 * pairs, name, LIMIT_US, NO_END, &|task| {
        let pair = &all[task / 2];
        if task % 2 == 0 {
            waiting(pair);
        } else {
            making(pair, task - 1);
        }
    });
    let [rounds, waited, lost, late] = [rounds, waited, lost, late].map(AtomicU64::into_inner);
    print!(
        "LOOKS_AND_NOTES how={waits:?} cpus={cpus} pairs={pairs} ended={} rounds={rounds} \
         had_to_wait={waited} lost={lost} late={late}",
        ran.ended
    );
    // On both sides of the moment, otherwise nothing was tried.
    let both_sides = (rounds / 10..rounds - rounds / 10).contains(&waited);
    let as_expected = if loses {
        lost >= ENOUGH
    } else {
        lost == 0 && both_sides
    };
    tries.ends(ran.ended == 2 * pairs && as_expected);
}

/// Tasks give up, or wake each other and sleep. Whoever takes one may find the CPU that it ran on still on
/// its stack. Where nothing prevents that, the try ends when it was seen.
pub fn stack_in_use<W: Sharing>(tries: &mut Tries, cpus: usize, meets: bool) {
    let most = if meets { 200_000 } else { 2000 };
    for (how, count) in [("giving_up", cpus + 1), ("waking", 2 * cpus)] {
        // The last round of each pair, which one of the two decides before it wakes the other one in it:
        // both have to sleep as often as they are woken.
        let last = [const { AtomicU64::new(u64::MAX) }; tasks::TASKS / 2];
        let ran = tasks::on::<W>(cpus, count, "stack_in_use", LIMIT_US, NO_END, &|task| {
            for round in 1.. {
                let is_last = round == most || tasks::met_count() >= ENOUGH;
                if how == "giving_up" {
                    if is_last {
                        return;
                    }
                    tasks::give_up::<W>();
                    continue;
                }
                let last = &last[task / 2];
                if task % 2 == 0 && is_last {
                    last.store(round, Relaxed);
                }
                tasks::wake::<W>(task ^ 1);
                tasks::sleep::<W>();
                if last.load(Relaxed) == round {
                    return;
                }
            }
        });
        print!(
            "STACK_IN_USE how={how} way={} cpus={cpus} tasks={count} ended={} turns={} \
             moves={}",
            W::NAME,
            ran.ended,
            ran.turns,
            ran.moves,
        );
        tries.ends_with(ran.ended == count && ran.moves > 0, meets);
    }
}
