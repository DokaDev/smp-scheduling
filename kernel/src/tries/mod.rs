// SPDX-License-Identifier: GPL-2.0-or-later
//! What docs/plan.md wants to see tried in the machine.

mod interrupts;
mod meeting;
mod registers;
mod steps;
mod wakeups;
mod ways;

use smp_scheduling::way::Queues;

use crate::tasks::{self, NO_END, Ran, Sharing};
use crate::{apic, cpu, wake};

use meeting::ENOUGH;

/// For one try with any number of CPUs. It takes a second at most, without KVM too.
const LIMIT_US: u64 = 20_000_000;

/// A CPU that has halted beside a task that it could run for so long was not only late.
const STAYS_US: u64 = 500_000;

pub struct Tries {
    made: u64,
    as_expected: u64,
    /// When the last one ended.
    ended: u64,
}

impl Tries {
    /// Ends the line that says what came out.
    fn ends(&mut self, as_expected: bool) {
        self.ends_with(as_expected, false);
    }

    /// The same. `meets`: the way does not prevent that a CPU goes to a stack that another one has not
    /// left, and that has to be seen. In all other tries it must not be seen once.
    fn ends_with(&mut self, as_expected: bool, meets: bool) {
        let mut as_expected = as_expected;
        if let Some(seen) = tasks::seen() {
            let met = seen.met;
            let us = apic::to_us(seen.halted_beside_work);
            print!(" stack_in_use={met} halted_beside_work_us={us}");
            let met_fits = if meets { met >= ENOUGH } else { met == 0 };
            as_expected &= met_fits && us < STAYS_US;
        }
        self.made += 1;
        self.as_expected += u64::from(as_expected);
        let now = cpu::now();
        println!(
            " ms={} {}",
            apic::to_us(now - self.ended) / 1000,
            if as_expected { "ok" } else { "NOT_EXPECTED" }
        );
        self.ended = now;
    }
}

/// The numbers of CPUs that the tries are made with.
fn counts() -> impl Iterator<Item = usize> {
    [1, 2, 3, 4, 8]
        .into_iter()
        .filter(|count| *count <= wake::there())
}

/// For tries that are not about turns. A CPU compares the queues after a number of turns, so a way that
/// evens out needs turns that end.
const fn turn_if_needed<W: Sharing>() -> u64 {
    if W::EVENS.is_some() { 50 } else { NO_END }
}

/// Whether tasks have changed the CPU, or not, as the way says.
fn moves_fit<W: Sharing>(ran: &Ran, cpus: usize, tasks: usize) -> bool {
    match W::QUEUES {
        Queues::One => ran.moves > 0 || cpus == 1 || tasks <= cpus,
        Queues::Each => ran.moves == 0 || W::TAKES.is_some() || W::EVENS.is_some(),
    }
}

/// Those of this run. All at once would be more messages than a CPU may send with KVM.
pub fn all() -> bool {
    let mut tries = Tries {
        made: 0,
        as_expected: 0,
        ended: cpu::now(),
    };
    if cfg!(feature = "stacks") {
        ways::with_one_queue(&mut tries);
        steps::with_one_queue(&mut tries);
    } else if cfg!(feature = "queues") {
        ways::with_own_queues(&mut tries);
        steps::with_own_queues(&mut tries);
    } else {
        registers::all(&mut tries);
        wakeups::all(&mut tries);
        interrupts::all(&mut tries);
        steps::all(&mut tries);
    }
    println!("TRIES {} as_expected={}", tries.made, tries.as_expected);
    tries.made == tries.as_expected
}
