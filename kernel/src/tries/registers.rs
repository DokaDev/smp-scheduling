// SPDX-License-Identifier: GPL-2.0-or-later
//! Each task has known values in its registers while it loses the CPU, and looks at them when it has
//! one again. Nothing but the switch or the interrupt lies in between: a function that calls the switch
//! has some of the registers on its stack, and would bring them back itself.

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::{LIMIT_US, Tries, counts};
use crate::known::{self, ALL, FLAGS};
use crate::switch::switch;
use crate::tasks::{self, NO_END, TASKS};

pub fn all(tries: &mut Tries) {
    for cpus in counts() {
        // Fewer than CPUs, as many, one more, and as many as there can be.
        let tasks = [1, cpus, cpus + 1, TASKS];
        for tasks in tasks.into_iter().skip(usize::from(cpus == 1)) {
            giving_up(tries, cpus, tasks);
            cut_off(tries, cpus, tasks);
        }
    }
}

/// With more tasks than CPUs there is always one that waits, so nobody stays where it is.
fn has_to_move(cpus: usize, tasks: usize) -> bool {
    cpus > 1 && tasks > cpus
}

fn giving_up(tries: &mut Tries, cpus: usize, tasks: usize) {
    const ROUNDS: u64 = 1000;

    let [wrong, compared] = [const { AtomicU64::new(0) }; 2];
    let ran = tasks::on(cpus, tasks, "giving_up", LIMIT_US, NO_END, &|task| {
        for round in 0..ROUNDS {
            let values = known::values(task as u64, round);
            let mut found = [0; 6];
            let mut switched = false;
            // SAFETY: `over_call` calls `switch` with both, once, and comes back at the next turn.
            unsafe {
                tasks::give_up_by(|save, load| {
                    known::over_call(&values, &mut found, switch, save, load);
                    switched = true;
                });
            }
            if switched {
                compared.fetch_add(1, Relaxed);
                let changed = values.iter().zip(found).filter(|(a, b)| **a != *b).count();
                wrong.fetch_add(changed as u64, Relaxed);
            }
            // Once more in the ordinary way. What lies on the stack has to be there afterwards.
            let on_stack = core::hint::black_box(values);
            tasks::give_up();
            let same = core::hint::black_box(&on_stack) == &known::values(task as u64, round);
            wrong.fetch_add(u64::from(!same), Relaxed);
        }
    });
    let [wrong, compared] = [wrong, compared].map(AtomicU64::into_inner);
    print!(
        "REGISTERS how=giving_up cpus={cpus} tasks={tasks} ended={} turns={} moves={} least_moves={} \
         compared={compared} wrong={wrong}",
        ran.ended, ran.turns, ran.moves, ran.least_moves
    );
    tries.ends(
        ran.ended == tasks
            && ran.turns >= tasks as u64 * ROUNDS * 2
            && (compared > 0 || tasks <= cpus)
            && (ran.least_moves > 0 || !has_to_move(cpus, tasks))
            && wrong == 0,
    );
}

fn cut_off(tries: &mut Tries, cpus: usize, tasks: usize) {
    const TURN_US: u64 = 50;
    const ROUNDS: u64 = 20;
    /// Of the loop of two instructions in which a task is cut off: longer than a turn.
    const LOOPS: u64 = 200_000;
    const RCX: usize = 1;
    const FLAGS_PLACE: usize = ALL.len() - 1;

    let wrong = AtomicU64::new(0);
    let ran = tasks::on(cpus, tasks, "cut_off", LIMIT_US, TURN_US, &|task| {
        for round in 0..ROUNDS {
            let mut values: [u64; ALL.len()] = known::values(task as u64, round);
            values[RCX] = LOOPS;
            // Bit 1 is always set, and bit 9 lets interrupts in.
            values[FLAGS_PLACE] = values[FLAGS_PLACE] & FLAGS | 1 << 9 | 1 << 1;
            let mut found = [0; ALL.len()];
            known::over_time(&values, &mut found);
            values[0] = values[0].wrapping_add(LOOPS);
            values[RCX] = 0;
            let changed = values.iter().zip(found).filter(|(a, b)| **a != *b).count();
            if changed > 0 {
                wrong.fetch_add(changed as u64, Relaxed);
            }
        }
    });
    let wrong = wrong.into_inner();
    print!(
        "REGISTERS how=cut_off cpus={cpus} tasks={tasks} ended={} cuts={} moves={} least_moves={} \
         wrong={wrong}",
        ran.ended, ran.cuts, ran.moves, ran.least_moves
    );
    tries.ends(
        ran.ended == tasks
            && (ran.cuts >= tasks as u64 || tasks <= cpus)
            && (ran.least_moves > 0 || !has_to_move(cpus, tasks))
            && wrong == 0,
    );
}
