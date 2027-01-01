// SPDX-License-Identifier: GPL-2.0-or-later
//! Each task has known values in its registers while it loses the CPU, and looks at them when it has
//! one again. Nothing but the switch or the interrupt lies in between: a function that calls the switch
//! has some of the registers on its stack, and would bring them back itself.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use smp_scheduling::way::OneQueue;

use super::{LIMIT_US, Tries, counts, moves_fit};
use crate::apic;
use crate::known::{self, ALL, FLAGS};
use crate::switch::switch;
use crate::tasks::{self, NO_END, Sharing, TASKS};

pub fn all(tries: &mut Tries) {
    for cpus in counts() {
        // Fewer than CPUs, as many, one more, and as many as there can be.
        let tasks = [1, cpus, cpus + 1, TASKS];
        for tasks in tasks.into_iter().skip(usize::from(cpus == 1)) {
            giving_up::<OneQueue>(tries, cpus, tasks);
            cut_off::<OneQueue>(tries, cpus, tasks);
        }
    }
}

/// With more tasks than CPUs there is always one that waits. Then all go on until each of them has lost
/// the CPU so often: one that finds nobody in the queue keeps it, and shows nothing.
fn least(cpus: usize, tasks: usize, times: u64) -> u64 {
    if tasks > cpus { times } else { 0 }
}

fn changed<const LEN: usize>(values: &[u64; LEN], found: &[u64; LEN]) -> u64 {
    values.iter().zip(found).filter(|(a, b)| a != b).count() as u64
}

/// Gives up with known values in the registers. If that was a switch: how many were others afterwards.
pub fn over_switch<W: Sharing>(task: usize, round: u64) -> Option<u64> {
    let values = known::values(task as u64, round);
    let mut found = [0; 6];
    let mut switched = false;
    // SAFETY: `over_call` calls `switch` with both, once, and comes back at the next turn.
    unsafe {
        tasks::give_up_by::<W>(|save, load| {
            known::over_call(&values, &mut found, switch, save, load);
            switched = true;
        });
    }
    switched.then(|| changed(&values, &found))
}

/// Goes round in a loop of two instructions with known values in all registers, as often as `loops` says,
/// and returns how many were others afterwards. Whatever comes meanwhile is an interrupt.
pub fn over_loop(task: usize, round: u64, loops: u64) -> u64 {
    const RCX: usize = 1;
    const FLAGS_PLACE: usize = ALL.len() - 1;

    let mut values: [u64; ALL.len()] = known::values(task as u64, round);
    values[RCX] = loops;
    // Bit 1 is always set, and bit 9 lets interrupts in.
    values[FLAGS_PLACE] = values[FLAGS_PLACE] & FLAGS | 1 << 9 | 1 << 1;
    let mut found = [0; ALL.len()];
    known::over_time(&values, &mut found);
    values[0] = values[0].wrapping_add(loops);
    values[RCX] = 0;
    changed(&values, &found)
}

pub fn giving_up<W: Sharing>(tries: &mut Tries, cpus: usize, tasks: usize) {
    if !tries.may_run::<W>() {
        return;
    }
    const ROUNDS: u64 = 1000;

    let least = least(cpus, tasks, ROUNDS);
    let [wrong, compared] = [const { AtomicU64::new(0) }; 2];
    let done = AtomicUsize::new(0);
    let ran = tasks::on::<W>(cpus, tasks, "giving_up", LIMIT_US, NO_END, &|task| {
        let mut own = 0;
        let mut round = 0;
        let mut is_done = false;
        while done.load(Relaxed) < tasks {
            round += 1;
            if let Some(changed) = over_switch::<W>(task, round) {
                own += 1;
                wrong.fetch_add(changed, Relaxed);
            }
            // Once more in the ordinary way. What lies on the stack has to be there afterwards.
            let values: [u64; 6] = known::values(task as u64, round);
            let on_stack = core::hint::black_box(values);
            tasks::give_up::<W>();
            let same = core::hint::black_box(&on_stack) == &known::values(task as u64, round);
            wrong.fetch_add(u64::from(!same), Relaxed);
            if !is_done && round >= ROUNDS && own >= least {
                is_done = true;
                done.fetch_add(1, Relaxed);
            }
        }
        compared.fetch_add(own, Relaxed);
    });
    let [wrong, compared] = [wrong, compared].map(AtomicU64::into_inner);
    print!(
        "REGISTERS how=giving_up way={} cpus={cpus} tasks={tasks} ended={} turns={} moves={} least_moves={} \
         compared={compared} wrong={wrong}",
        W::NAME,
        ran.ended,
        ran.turns,
        ran.moves,
        ran.least_moves
    );
    tries.ends(
        ran.ended == tasks
            && compared >= least * tasks as u64
            && moves_fit::<W>(&ran, cpus, tasks)
            && wrong == 0,
    );
}

pub fn cut_off<W: Sharing>(tries: &mut Tries, cpus: usize, tasks: usize) {
    if !tries.may_run::<W>() {
        return;
    }
    // With few tasks each CPU takes one that another one is just leaving. Where it has to wait for the stack,
    // turns of 50 us were over before the task had got on, without KVM on 8 CPUs more than 30 times in a
    // row.
    let turn_us = if tasks == TASKS { 50 } else { 200 };
    /// In turns. A timer that takes twice the time would change nothing else here. The machine underneath can
    /// make one turn longer, but not all of them. With turns of 50 us and as few tasks as can be the shortest
    /// had 78 us at most in right kernels. With many tasks one of them is cut off sooner now and then, and that
    /// hides such a timer.
    const MOST_SHORTEST: u64 = 2;
    const CUTS: u64 = 10;
    // Of the loop of two instructions in which a task is cut off: longer than a turn.
    let loops = 4000 * turn_us;

    let least = least(cpus, tasks, CUTS);
    let wrong = AtomicU64::new(0);
    let done = AtomicUsize::new(0);
    let ran = tasks::on::<W>(cpus, tasks, "cut_off", LIMIT_US, turn_us, &|task| {
        let mut round = 0;
        let mut is_done = false;
        while done.load(Relaxed) < tasks {
            round += 1;
            wrong.fetch_add(over_loop(task, round, loops), Relaxed);
            if !is_done && round >= CUTS && tasks::cuts_of(task) >= least {
                is_done = true;
                done.fetch_add(1, Relaxed);
            }
        }
    });
    let wrong = wrong.into_inner();
    let shortest = if ran.cuts > 0 { ran.shortest_cut } else { 0 };
    print!(
        "REGISTERS how=cut_off way={} cpus={cpus} tasks={tasks} ended={} cuts={} shortest_cut_us={} \
         went_on={} moves={} least_moves={} wrong={wrong}",
        W::NAME,
        ran.ended,
        ran.cuts,
        apic::to_us(shortest),
        ran.went_on,
        ran.moves,
        ran.least_moves
    );
    tries.ends(
        ran.ended == tasks
            && ran.cuts >= least * tasks as u64
            && moves_fit::<W>(&ran, cpus, tasks)
            && !ran.cut_too_early
            && (least == 0 || shortest < apic::from_us(MOST_SHORTEST * turn_us))
            && wrong == 0,
    );
}
