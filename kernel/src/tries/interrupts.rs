// SPDX-License-Identifier: GPL-2.0-or-later
//! Interrupts that wake tasks, whatever the CPU does when they are due, and tasks that sleep until a time.

use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};

use smp_scheduling::way::OneQueue;

use super::meeting::{ENOUGH, Edge, NO_ANSWER_US, most_rounds, work};
use super::{LIMIT_US, Tries, counts};
use crate::tasks::{self, HaltsTooLate, NO_END, Sharing, TASKS, Watched};
use crate::{apic, cpu};

pub fn all(tries: &mut Tries) {
    for cpus in counts() {
        for tasks in [2, cpus + 2, TASKS]
            .into_iter()
            .skip(usize::from(cpus == 1))
        {
            woken_by_interrupts(tries, cpus, tasks);
        }
        for tasks in [1, TASKS] {
            until_a_time(tries, cpus, tasks);
        }
    }
    before_the_halt::<OneQueue>(tries, "with_the_halt", false);
    before_the_halt::<HaltsTooLate>(tries, "before_the_halt", true);
}

/// One half of the tasks sleeps, the other half gives up all the time, so that a CPU is often between two
/// tasks when its timer is due. The handler wakes the sleeping ones in turn. A wakeup that is lost leaves
/// a task asleep for good, and one too many ends a sleep for which none was given.
fn woken_by_interrupts(tries: &mut Tries, cpus: usize, tasks: usize) {
    const WAKEUPS: usize = 800;
    const EVERY_US: u64 = 20;
    type W = Watched<OneQueue>;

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
    let ran = tasks::interrupted(EVERY_US, &wakes, || {
        tasks::on::<W>(cpus, tasks, "interrupts", LIMIT_US, NO_END, &|task| {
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
        })
    });
    let wrong = wrong.into_inner();
    print!(
        "WOKEN_BY_INTERRUPTS cpus={cpus} tasks={tasks} ended={} wakeups={} due_between_two_tasks={} \
         turns={} moves={} halts={} messages={} stack_in_use={} wrong={wrong}",
        ran.ended,
        sleeps * sleepers,
        ran.between,
        ran.turns,
        ran.moves,
        ran.halts,
        apic::sent_count() - before,
        ran.met,
    );
    tries.ends(
        ran.ended == tasks && (ran.between > 0 || tasks <= cpus) && ran.met == 0 && wrong == 0,
    );
}

/// How late it was says something about the timer and the machine underneath, and is only printed.
fn until_a_time(tries: &mut Tries, cpus: usize, tasks: usize) {
    const SLEEPS: u64 = 20;

    let [too_early, latest] = [const { AtomicU64::new(0) }; 2];
    let ran = tasks::on::<OneQueue>(cpus, tasks, "until_a_time", LIMIT_US, NO_END, &|task| {
        for sleep in 0..SLEEPS {
            // Another order than that of the numbers, and now and then a time that has passed.
            let us = (task as u64 * 7 + sleep * 13) % 32 * 10;
            let time = cpu::now() + apic::from_us(us);
            tasks::sleep_until::<OneQueue>(time);
            match cpu::now().checked_sub(time) {
                Some(late) => latest.fetch_max(late, Relaxed),
                None => too_early.fetch_add(1, Relaxed),
            };
        }
    });
    let [too_early, latest] = [too_early, latest].map(AtomicU64::into_inner);
    print!(
        "SLEEPS_UNTIL cpus={cpus} tasks={tasks} ended={} sleeps={} halts={} latest_us={} too_early={too_early}",
        ran.ended,
        SLEEPS * tasks as u64,
        ran.halts,
        apic::to_us(latest),
    );
    tries.ends(ran.ended == tasks && too_early == 0);
}

/// One CPU and one task, which sleeps. The interrupt that wakes it is steered to where the CPU has left the
/// task and has not halted yet. It has to end the halt. If it came before and the CPU halts nevertheless,
/// the task lies in the queue until the next interrupt, which is far away.
fn before_the_halt<W: Sharing>(tries: &mut Tries, interrupts_on: &str, lies_expected: bool) {
    /// From setting the timer to the interrupt. With 20 and KVM nearly every interrupt found the task still
    /// running, even if it slept at once.
    const AHEAD_US: u64 = 100;

    let most = most_rounds(lies_expected);
    let asleep = AtomicBool::new(false);
    let found_running = AtomicBool::new(false);
    let [rounds, ran, lay] = [const { AtomicU64::new(0) }; 3];
    let wakes = || {
        if asleep.swap(false, Relaxed) {
            found_running.store(cpu::this().tasks.running() == 0, Relaxed);
            tasks::wake::<W>(0);
        }
    };
    tasks::interrupted(2 * NO_ANSWER_US, &wakes, || {
        tasks::on::<W>(1, 1, "before_the_halt", LIMIT_US, NO_END, &|_| {
            let mut edge = Edge::new();
            for round in 1..=most {
                asleep.store(true, Relaxed);
                let begin = cpu::now();
                tasks::interrupt_at(begin + apic::from_us(AHEAD_US));
                work(edge.near(round));
                tasks::sleep::<W>();
                let is_late = cpu::now() - begin > apic::from_us(NO_ANSWER_US);
                lay.fetch_add(u64::from(is_late), Relaxed);
                rounds.fetch_add(1, Relaxed);
                let was_running = found_running.load(Relaxed);
                ran.fetch_add(u64::from(was_running), Relaxed);
                if lay.load(Relaxed) == ENOUGH {
                    return;
                }
                edge.came(was_running);
            }
        })
    });
    let [rounds, ran, lay] = [rounds, ran, lay].map(AtomicU64::into_inner);
    print!(
        "BEFORE_THE_HALT interrupts_on={interrupts_on} rounds={rounds} task_still_ran={ran} \
         lay_in_queue={lay}"
    );
    let both_sides = (rounds / 10..rounds - rounds / 10).contains(&ran);
    tries.ends((lay > 0) == lies_expected && (both_sides || lay == ENOUGH));
}
