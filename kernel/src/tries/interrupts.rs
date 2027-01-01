// SPDX-License-Identifier: GPL-2.0-or-later
//! Interrupts that wake tasks, whatever the CPU does when they are due, and tasks that sleep until a time.

use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};

use smp_scheduling::way::OneQueue;

use super::meeting::{ENOUGH, Edge, MOST_ROUNDS, NO_ANSWER_US, work};
use super::{LIMIT_US, Tries, counts, turn_if_needed};
use crate::tasks::{self, HaltsTooLate, NO_END, Sharing, TASKS, Watched};
use crate::{apic, clocks, cpu};

/// Of many interrupts the one that is the least late is not later than this. It was 50 us at most, in 156
/// tries.
const MOST_LATE_US: u64 = 500;

pub fn all(tries: &mut Tries) {
    for cpus in counts() {
        for tasks in [2, cpus + 2, TASKS]
            .into_iter()
            .skip(usize::from(cpus == 1))
        {
            woken_by_interrupts::<Watched<OneQueue>>(tries, cpus, tasks);
        }
        for tasks in [1, TASKS] {
            until_a_time::<Watched<OneQueue>>(tries, cpus, tasks);
        }
    }
    before_the_halt::<OneQueue>(tries, "with_the_halt", false);
    before_the_halt::<HaltsTooLate>(tries, "before_the_halt", true);
}

/// One half of the tasks sleeps, the other half gives up all the time, so that a CPU is often between two
/// tasks when its timer is due. The handler wakes the sleeping ones in turn. A wakeup that is lost leaves
/// a task asleep for good, and one too many ends a sleep for which none was given. With more tasks than
/// CPUs that is done again until the timer was due between two tasks often enough.
pub fn woken_by_interrupts<W: Sharing>(tries: &mut Tries, cpus: usize, tasks: usize) {
    const WAKEUPS: usize = 800;
    const OFTEN_ENOUGH: u64 = 10;
    const MOST_BLOCKS: u64 = 50;

    // With KVM the handler takes 20 us in the middle, and the tasks need some time in between.
    let every_us = if cpu::is_emulated() { 20 } else { 40 };
    let sleepers = tasks / 2;
    let sleeps = WAKEUPS / sleepers;
    let given = AtomicUsize::new(0);
    let awake = AtomicUsize::new(0);
    let wrong = AtomicU64::new(0);
    let before = apic::sent_count();
    let wakes = || {
        let number = given.fetch_add(1, Relaxed);
        if number < sleeps * sleepers {
            tasks::wake::<W>(number % sleepers);
        }
    };
    let work = |task| {
        if task >= sleepers {
            while awake.load(Relaxed) < sleepers {
                tasks::give_up::<W>();
            }
            return;
        }
        for sleep in 0..sleeps {
            tasks::sleep::<W>();
            // The number of its wakeup was given before.
            let too_early = given.load(Relaxed) <= sleep * sleepers + task;
            wrong.fetch_add(u64::from(too_early), Relaxed);
        }
        awake.fetch_add(1, Relaxed);
    };
    let mut all_ended = true;
    let [mut blocks, mut between, mut turns, mut moves, mut halts] = [0; 5];
    while blocks == 0 || tasks > cpus && between < OFTEN_ENOUGH && blocks < MOST_BLOCKS {
        given.store(0, Relaxed);
        awake.store(0, Relaxed);
        let ran = tasks::interrupted(every_us, &wakes, || {
            let turn_us = turn_if_needed::<W>();
            tasks::on::<W>(cpus, tasks, "interrupts", LIMIT_US, turn_us, &work)
        });
        all_ended &= ran.ended == tasks;
        blocks += 1;
        between += ran.between;
        turns += ran.turns;
        moves += ran.moves;
        halts += ran.halts;
    }
    let wrong = wrong.into_inner();
    print!(
        "WOKEN_BY_INTERRUPTS way={} cpus={cpus} tasks={tasks} all_ended={all_ended} blocks={blocks} \
         wakeups={} due_between_two_tasks={between} turns={turns} moves={moves} halts={halts} \
         messages={} wrong={wrong}",
        W::NAME,
        blocks * (sleeps * sleepers) as u64,
        apic::sent_count() - before,
    );
    let often_enough = between >= OFTEN_ENOUGH || tasks <= cpus;
    tries.ends(all_ended && often_enough && wrong == 0);
}

/// How late the latest was says something about the machine underneath, and is only printed. But that one
/// does not make all of them late. A task can have moved, so it may find a time that is earlier by as much
/// as the clocks are apart.
pub fn until_a_time<W: Sharing>(tries: &mut Tries, cpus: usize, tasks: usize) {
    const SLEEPS: u64 = 20;

    let [too_early, latest] = [const { AtomicU64::new(0) }; 2];
    let least = AtomicU64::new(u64::MAX);
    let turn_us = turn_if_needed::<W>();
    let ran = tasks::on::<W>(cpus, tasks, "until_a_time", LIMIT_US, turn_us, &|task| {
        for sleep in 0..SLEEPS {
            // Another order than that of the numbers, and now and then a time that has passed.
            let us = (task as u64 * 7 + sleep * 13) % 32 * 10;
            let time = cpu::now() + apic::from_us(us);
            tasks::sleep_until::<W>(time);
            let now = cpu::now_in_order();
            if now + clocks::apart() < time {
                too_early.fetch_add(1, Relaxed);
            }
            let late = now.saturating_sub(time);
            latest.fetch_max(late, Relaxed);
            // One whose time had passed already has not waited for the timer.
            if us > 0 {
                least.fetch_min(late, Relaxed);
            }
        }
    });
    let [too_early, latest, least] = [too_early, latest, least].map(AtomicU64::into_inner);
    print!(
        "SLEEPS_UNTIL way={} cpus={cpus} tasks={tasks} ended={} sleeps={} moves={} halts={} \
         least_late_us={} latest_us={} too_early={too_early}",
        W::NAME,
        ran.ended,
        SLEEPS * tasks as u64,
        ran.moves,
        ran.halts,
        apic::to_us(least),
        apic::to_us(latest),
    );
    tries.ends(ran.ended == tasks && too_early == 0 && least < apic::from_us(MOST_LATE_US));
}

/// One CPU and one task, which sleeps. The interrupt that wakes it is steered to where the CPU has left the
/// task and has not halted yet. It has to end the halt. If it came before and the CPU halts nevertheless,
/// the task lies in the queue until the next interrupt, which is far away. That another one came long after
/// it tells this from a CPU that the machine underneath took away. Any other one, as the timer may come a
/// little early and is only set again then, but the halt has ended: with a rate that was measured 0.9 % too
/// high it was 2 ms early each time, and the wrong order did not end, as no wakeup seemed to lie.
fn before_the_halt<W: Sharing>(tries: &mut Tries, interrupts_on: &str, lies_expected: bool) {
    /// From setting the timer to the interrupt. With 20 and KVM nearly every interrupt found the task still
    /// running, even if it slept at once.
    const AHEAD_US: u64 = 100;
    const ENDS_AFTER_US: u64 = LIMIT_US / 2;

    let woken_at = AtomicU64::new(0);
    let asleep = AtomicBool::new(false);
    let found_running = AtomicBool::new(false);
    let [rounds, ran, lay, late] = [const { AtomicU64::new(0) }; 4];
    let [due, too_late, latest] = [const { AtomicU64::new(0) }; 3];
    let least = AtomicU64::new(u64::MAX);
    let wakes = || {
        if asleep.swap(false, Relaxed) {
            let now = cpu::now();
            woken_at.store(now, Relaxed);
            let after = now - due.load(Relaxed);
            too_late.fetch_add(after, Relaxed);
            latest.fetch_max(after, Relaxed);
            least.fetch_min(after, Relaxed);
            found_running.store(cpu::this().tasks.running() == 0, Relaxed);
            tasks::wake::<W>(0);
        }
    };
    tasks::interrupted(4 * NO_ANSWER_US, &wakes, || {
        tasks::on::<W>(1, 1, "before_the_halt", LIMIT_US, NO_END, &|_| {
            let mut edge = Edge::new();
            let end = cpu::now() + apic::from_us(ENDS_AFTER_US);
            for round in 1..=MOST_ROUNDS {
                asleep.store(true, Relaxed);
                let begin = cpu::now();
                let time = begin + apic::from_us(AHEAD_US);
                due.store(time, Relaxed);
                tasks::interrupt_at(time);
                work(edge.near(round));
                tasks::sleep::<W>();
                let latest_interrupt = cpu::this().timer_came.load(Relaxed);
                let waited = latest_interrupt.saturating_sub(woken_at.load(Relaxed));
                if waited > apic::from_us(NO_ANSWER_US) {
                    lay.fetch_add(1, Relaxed);
                } else if cpu::now() - begin > apic::from_us(NO_ANSWER_US) {
                    late.fetch_add(1, Relaxed);
                }
                rounds.fetch_add(1, Relaxed);
                let was_running = found_running.load(Relaxed);
                ran.fetch_add(u64::from(was_running), Relaxed);
                if lay.load(Relaxed) == ENOUGH {
                    return;
                }
                edge.came(was_running);
                assert!(
                    cpu::now() < end,
                    "{interrupts_on}: round={round} task_still_ran={} lay={} late={} near={} \
                     interrupts_late_by_us={} latest_us={}",
                    ran.load(Relaxed),
                    lay.load(Relaxed),
                    late.load(Relaxed),
                    edge.near(round + 1),
                    apic::to_us(too_late.load(Relaxed)) / round,
                    apic::to_us(latest.load(Relaxed)),
                );
            }
        })
    });
    let [rounds, ran, lay, late] = [rounds, ran, lay, late].map(AtomicU64::into_inner);
    let [too_late, latest, least] =
        [too_late, latest, least].map(|time| apic::to_us(time.into_inner()));
    print!(
        "BEFORE_THE_HALT interrupts_on={interrupts_on} rounds={rounds} task_still_ran={ran} \
         lay_in_queue={lay} late={late} interrupts_late_by_us={} least_us={least} latest_us={latest}",
        too_late / rounds
    );
    let both_sides = (rounds / 10..rounds - rounds / 10).contains(&ran);
    let as_expected = if lies_expected {
        lay >= ENOUGH
    } else {
        lay == 0 && both_sides
    };
    tries.ends(as_expected && least < MOST_LATE_US);
}
