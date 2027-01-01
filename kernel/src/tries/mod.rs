// SPDX-License-Identifier: GPL-2.0-or-later
//! What docs/plan.md wants to see tried in the machine.

mod interrupts;
mod meeting;
mod registers;
mod steps;
mod wakeups;
mod ways;

use smp_scheduling::way::Queues;

use crate::tasks::{self, Ran, Sharing};
use crate::{apic, cpu, wake};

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
        let halted = tasks::halted_beside_work().map(apic::to_us);
        if let Some(us) = halted {
            print!(" halted_beside_work_us={us}");
        }
        let as_expected = as_expected && halted.is_none_or(|us| us < STAYS_US);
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
