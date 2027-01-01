// SPDX-License-Identifier: GPL-2.0-or-later
//! What docs/plan.md wants to see tried in the machine.

mod interrupts;
mod meeting;
mod registers;
mod steps;
mod wakeups;

use crate::{apic, cpu, wake};

/// For one try with any number of CPUs. It takes a second at most, without KVM too.
const LIMIT_US: u64 = 20_000_000;

pub struct Tries {
    made: u64,
    as_expected: u64,
    /// When the last one ended.
    ended: u64,
}

impl Tries {
    /// Ends the line that says what came out.
    fn ends(&mut self, as_expected: bool) {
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

pub fn all() -> bool {
    let mut tries = Tries {
        made: 0,
        as_expected: 0,
        ended: cpu::now(),
    };
    registers::all(&mut tries);
    wakeups::all(&mut tries);
    interrupts::all(&mut tries);
    steps::all(&mut tries);
    println!("TRIES {} as_expected={}", tries.made, tries.as_expected);
    tries.made == tries.as_expected
}
