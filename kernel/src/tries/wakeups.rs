// SPDX-License-Identifier: GPL-2.0-or-later
//! Tasks that sleep and wake each other.

use core::sync::atomic::{
    AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use smp_locks::memory::Real;
use smp_scheduling::Calls;
use smp_scheduling::waiters::Waiters;
use smp_scheduling::way::{NotesTooLate, NothingWaitsForLeft, OneQueue};

use super::meeting::{ENOUGH, Edge, MOST_ROUNDS, Meeting, NO_ANSWER_US};
use super::{LIMIT_US, Tries, counts};
use crate::tasks::{self, NO_END, QueueLock, Sharing, Watched};
use crate::{apic, cpu};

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
    let most = MOST_ROUNDS;
    let meeting = Meeting::new();
    let answered = [const { AtomicU64::new(0) }; cpu::MOST];
    let answered = &answered[..sleepers];
    let steps = [const { AtomicU64::new(0) }; cpu::MOST];
    let [asked, rounds, needed, lay, late] = [const { AtomicU64::new(0) }; 5];
    let [latest, its_step] = [const { AtomicU64::new(0) }; 2];
    tasks::on::<W>(cpus, cpus, "waker_goes_on", LIMIT_US, NO_END, &|task| {
        if task > sleepers {
            while answered[0].load(Relaxed) != most {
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
                    return;
                }
                meeting.follows_and(round, tasks::gets_on);
            }
        }
        let mut edge = Edge::new();
        for round in 1.. {
            let is_last = round == most || lay.load(Relaxed) == ENOUGH;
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
            while !answered.iter().all(|last| last.load(Acquire) == round) {
                if !has_called_all && cpu::now() - begin > apic::from_us(NO_ANSWER_US) {
                    if (0..cpus).any(tasks::halts_uncalled) {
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
            let time = cpu::now() - begin;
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
    let [rounds, needed, lay, late] = [rounds, needed, lay, late].map(AtomicU64::into_inner);
    let [latest, its_step] = [latest, its_step].map(|time| apic::to_us(time.into_inner()));
    print!(
        "WAKER_GOES_ON way={} noted={:?} cpus={cpus} sleepers={sleepers} rounds={rounds} \
         needed_a_message={needed} lay_in_queue={lay} late={late} latest_us={latest} \
         a_cpu_did_not_get_on_for_us={its_step}",
        W::NAME,
        W::NOTED,
    );
    // On both sides of the edge, otherwise nothing was tried.
    let both_sides = (rounds / 10..rounds - rounds / 10).contains(&needed);
    tries.ends(if lies_expected {
        lay >= ENOUGH
    } else {
        lay == 0 && both_sides
    });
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
    #[repr(align(128))]
    struct Pair {
        list: List,
        ready: AtomicU64,
        /// Twice the number of the round, and 1 more if the first one had to wait in it.
        answered: AtomicU64,
        meeting: Meeting,
    }

    let loses = waits == Waits::LooksFirst;
    let most = MOST_ROUNDS;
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
            let is_last = round == most || lost.load(Relaxed) >= ENOUGH;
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
                if !is_lost && cpu::now() - begin > apic::from_us(NO_ANSWER_US) {
                    if nobody_called && tasks::halts_uncalled(tasks::cpu_of(waiting)) {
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
