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

use super::meeting::{ENOUGH, Edge, Meeting, NO_ANSWER_US, most_rounds};
use super::{LIMIT_US, Tries, counts};
use crate::tasks::{self, NO_END, QueueLock, Sharing, Watched};
use crate::{apic, cpu};

pub fn all(tries: &mut Tries) {
    for cpus in counts() {
        for pairs in [1, cpus, 16].into_iter().skip(usize::from(cpus == 1)) {
            in_turns(tries, cpus, pairs, NO_END);
            in_turns(tries, cpus, pairs, 50);
        }
    }
    for cpus in counts().filter(|cpus| *cpus > 1) {
        waker_goes_on::<OneQueue>(tries, cpus, "before_last_look", false);
        waker_goes_on::<NotesTooLate>(tries, cpus, "after_last_look", true);
        for waits in [Waits::LooksFirst, Waits::NotesFirst, Waits::BehindLock] {
            for pairs in [1, cpus / 2].into_iter().take(cpus / 2) {
                looks_and_notes(tries, cpus, pairs, waits);
            }
        }
        stack_in_use::<Watched<OneQueue>>(tries, cpus, "put_back_by_left", false);
        if cpu::is_emulated() {
            stack_in_use::<Watched<NothingWaitsForLeft>>(tries, cpus, "nothing", true);
        }
    }
}

/// In each pair one task wakes the other one and sleeps. Each wakeup has to end one sleep: with one that
/// is lost both sleep for good, and with one too many a task finds the number of the round before.
fn in_turns(tries: &mut Tries, cpus: usize, pairs: usize, turn_us: u64) {
    const ROUNDS: u64 = 200;

    let rounds = [const { AtomicU64::new(0) }; tasks::TASKS];
    let wrong = AtomicU64::new(0);
    let before = apic::sent_count();
    let ran = tasks::on::<OneQueue>(cpus, 2 * pairs, "in_turns", LIMIT_US, turn_us, &|task| {
        let other = task ^ 1;
        let begins = task < other;
        for round in 1..=ROUNDS {
            if !begins {
                tasks::sleep::<OneQueue>();
            }
            let seen = rounds[other].load(Relaxed);
            let expected = if begins { round - 1 } else { round };
            wrong.fetch_add(u64::from(seen != expected), Relaxed);
            rounds[task].store(round, Relaxed);
            tasks::wake::<OneQueue>(other);
            if begins {
                tasks::sleep::<OneQueue>();
            }
        }
    });
    let wrong = wrong.into_inner();
    print!(
        "IN_TURNS cpus={cpus} pairs={pairs} cut_off={} ended={} wakeups={} turns={} moves={} halts={} \
         messages={} wrong={wrong}",
        turn_us != NO_END,
        ran.ended,
        2 * ROUNDS * pairs as u64,
        ran.turns,
        ran.moves,
        ran.halts,
        apic::sent_count() - before,
    );
    tries.ends(ran.ended == 2 * pairs && wrong == 0);
}

/// One task wakes the other one and keeps its CPU until that one has answered. All other CPUs but one
/// have a task that does not end. So the last CPU has to do it, which has nothing to do and halts, or is
/// about to. If nobody calls it the task lies in the queue: whoever waits for the answer notes that after
/// a while and calls all.
///
/// The moment that counts is short: where the CPU notes that it halts. A wakeup that needs a message came
/// after it.
fn waker_goes_on<W: Sharing>(tries: &mut Tries, cpus: usize, noted: &str, lies_expected: bool) {
    let most = most_rounds(lies_expected);
    let meeting = Meeting::new();
    let [asked, answered, rounds, needed, lay] = [const { AtomicU64::new(0) }; 5];
    tasks::on::<W>(cpus, cpus, "waker_goes_on", LIMIT_US, NO_END, &|task| {
        if task == 1 {
            loop {
                tasks::sleep::<W>();
                let round = asked.load(Acquire);
                answered.store(round, Release);
                if round == most {
                    return;
                }
                meeting.follows(round);
            }
        }
        if task > 1 {
            while answered.load(Relaxed) != most {
                core::hint::spin_loop();
            }
            return;
        }
        let mut edge = Edge::new();
        for round in 1.. {
            let is_last = round == most || lay.load(Relaxed) == ENOUGH;
            let round = if is_last { most } else { round };
            asked.store(round, Release);
            let mut needs_message = false;
            tasks::act::<W>(|me| {
                let calls = me.wake(1);
                needs_message = !calls.is_empty();
                calls
            });
            needed.fetch_add(u64::from(needs_message), Relaxed);

            let begin = cpu::now();
            let mut is_late = false;
            while answered.load(Acquire) != round {
                if !is_late && cpu::now() - begin > apic::from_us(NO_ANSWER_US) {
                    is_late = true;
                    lay.fetch_add(1, Relaxed);
                    tasks::call_all_others();
                }
                core::hint::spin_loop();
            }
            rounds.fetch_add(1, Relaxed);
            if is_last {
                return;
            }
            edge.came(needs_message);
            meeting.leads(round, edge.near(round));
        }
    });
    let [rounds, needed, lay] = [rounds, needed, lay].map(AtomicU64::into_inner);
    print!(
        "WAKER_GOES_ON noted={noted} cpus={cpus} rounds={rounds} needed_a_message={needed} \
         lay_in_queue={lay}"
    );
    // On both sides of the edge, otherwise nothing was tried.
    let both_sides = (rounds / 10..rounds - rounds / 10).contains(&needed);
    tries.ends((lay > 0) == lies_expected && (both_sides || lay == ENOUGH));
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
/// what it waits for. If no answer comes it wakes once more, and that wakeup finds the task in the list.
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
    let most = most_rounds(loses);
    let all = [const {
        Pair {
            list: List::NEW,
            ready: AtomicU64::new(0),
            answered: AtomicU64::new(0),
            meeting: Meeting::new(),
        }
    }; cpu::MOST / 2];
    let [rounds, waited, lost] = [const { AtomicU64::new(0) }; 3];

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
    let making = |pair: &Pair| {
        let mut edge = Edge::new();
        for round in 1.. {
            let is_last = round == most || lost.load(Relaxed) >= ENOUGH;
            pair.ready
                .store(if is_last { u64::MAX } else { round }, Release);
            tasks::act::<OneQueue>(|me| pair.list.wake_first(me));
            let begin = cpu::now();
            let has_answered = || pair.answered.load(Acquire) >= 2 * round;
            while !has_answered() {
                if cpu::now() - begin > apic::from_us(NO_ANSWER_US) {
                    lost.fetch_add(1, Relaxed);
                    tasks::act::<OneQueue>(|me| pair.list.wake_first(me));
                    while !has_answered() {
                        tasks::give_up::<OneQueue>();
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
            making(pair);
        }
    });
    let [rounds, waited, lost] = [rounds, waited, lost].map(AtomicU64::into_inner);
    print!(
        "LOOKS_AND_NOTES how={waits:?} cpus={cpus} pairs={pairs} ended={} rounds={rounds} \
         had_to_wait={waited} lost={lost}",
        ran.ended
    );
    // On both sides of the moment, otherwise nothing was tried.
    let both_sides = (rounds / 10..rounds - rounds / 10).contains(&waited);
    tries.ends(ran.ended == 2 * pairs && (lost > 0) == loses && (both_sides || lost >= ENOUGH));
}

/// Tasks give up, or wake each other and sleep. Whoever takes one may find the CPU that it ran on still on
/// its stack. Where nothing prevents that, the try ends when it was seen.
fn stack_in_use<W: Sharing>(tries: &mut Tries, cpus: usize, prevents: &str, meets: bool) {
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
            "STACK_IN_USE how={how} prevents={prevents} cpus={cpus} tasks={count} ended={} turns={} \
             moves={} stack_in_use={}",
            ran.ended, ran.turns, ran.moves, ran.met
        );
        tries.ends(ran.ended == count && ran.moves > 0 && (ran.met > 0) == meets);
    }
}
