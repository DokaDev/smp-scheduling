// SPDX-License-Identifier: GPL-2.0-or-later
//! Tasks that sleep and wake each other.

use core::sync::atomic::{
    AtomicI64, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use smp_scheduling::way::{NotesTooLate, OneQueue};

use super::{LIMIT_US, Tries, counts};
use crate::tasks::{self, NO_END, Sharing};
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
/// The moment that counts is short. So the next wakeup comes a little earlier after one that needed a
/// message, and a little later after one that did not: each of them is close to where the CPU notes that
/// it halts, on one side or on the other.
fn waker_goes_on<W: Sharing>(tries: &mut Tries, cpus: usize, noted: &str, lies_expected: bool) {
    /// Far longer than an answer takes, also if the machine underneath takes a CPU away for a while.
    const NO_ANSWER_US: u64 = 50_000;
    /// After so many the try has shown what it can.
    const ENOUGH: u64 = 3;

    /// More than one such step lies between two readings of the clock.
    fn work(steps: i64) {
        (0..steps).for_each(|number| {
            core::hint::black_box(number);
        });
    }

    // What goes wrong ends the try. Without KVM it took more than 2000 rounds once.
    let most = if lies_expected { 20_000 } else { 2000 };
    let step = if cpu::is_emulated() { 32 } else { 4 };
    // How much later the waker comes, or if it is below 0 the other one.
    let later = AtomicI64::new(0);
    let [asked, answered, rounds, needed, lay] = [const { AtomicU64::new(0) }; 5];
    tasks::on::<W>(cpus, cpus, "waker_goes_on", LIMIT_US, NO_END, &|task| {
        if task == 1 {
            loop {
                tasks::sleep::<W>();
                let round = asked.load(Acquire);
                let later = later.load(Relaxed);
                answered.store(round, Release);
                if round == most {
                    return;
                }
                work(-later);
            }
        }
        if task > 1 {
            while answered.load(Relaxed) != most {
                core::hint::spin_loop();
            }
            return;
        }
        let mut edge = 0;
        for round in 1.. {
            let is_last = round == most || lay.load(Relaxed) == ENOUGH;
            let round = if is_last { most } else { round };
            let next = edge + (round as i64 * 5 % 9 - 4) * step;
            later.store(next, Relaxed);
            asked.store(round, Release);
            let mut needs_message = false;
            tasks::act::<W>(|me| {
                let calls = me.wake(1);
                needs_message = !calls.is_empty();
                calls
            });
            needed.fetch_add(u64::from(needs_message), Relaxed);
            edge += if needs_message { -step } else { step };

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
            work(next);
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
