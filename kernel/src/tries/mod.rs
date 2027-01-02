// SPDX-License-Identifier: GPL-2.0-or-later
//! What docs/plan.md wants to see tried in the machine.

mod interrupts;
mod meeting;
mod paths;
mod registers;
pub mod sleeping;
mod steps;
mod wakeups;
mod ways;

use smp_scheduling::way::{Queues, Way};

use crate::tasks::{self, NO_END, Ran, Sharing};
use crate::{apic, cpu, wake};

use meeting::ENOUGH;

/// For one try with any number of CPUs. It takes a second at most, without KVM too.
const LIMIT_US: u64 = 20_000_000;

/// A CPU that has halted beside a task that it could run for so long was not only late: nobody has called it. With
/// one message in 100 or in 400 not sent at most 8 tries of a run showed that, mostly `ends`. What else notices it is
/// `lost_calls`, `waker_goes_on`, `gives_up`, `timer_calls` and the steps.
const STAYS_US: u64 = 500_000;

/// A try that took longer is not as expected. The count of the timer has 32 bits and is used up after 4.29 s, so a
/// CPU that halts wakes by then and looks into the queue. A message that was lost only costs that time. Where nothing
/// is `Watched` nothing else shows it: `loops_then_sleeps` took 4.3 s with one message not sent. In
/// right kernels a try took 2.5 s at most, apart from `waker_goes_on` and the steps that have to go
/// wrong, which say so with `may_last`.
const MOST_MS: u64 = 4000;

pub struct Tries {
    made: u64,
    as_expected: u64,
    /// When the last one ended.
    ended: u64,
    /// The one that ends next may take longer than `MOST_MS`.
    may_last: bool,
}

impl Tries {
    /// Without `Watched` nothing stops a CPU that goes to a stack which another one has not left, and that
    /// damages it. So such a try is only made while none has gone wrong.
    fn may_run<W: Sharing>(&self) -> bool {
        W::IS_WATCHED || self.made == self.as_expected
    }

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
        let lost = tasks::lost_calls();
        print!(" lost_calls={lost}");
        as_expected &= lost == 0;
        let now = cpu::now();
        let ms = apic::to_us(now.saturating_sub(self.ended)) / 1000;
        as_expected &= ms <= MOST_MS || core::mem::take(&mut self.may_last);
        self.may_last = false;
        self.made += 1;
        self.as_expected += u64::from(as_expected);
        println!(
            " ms={ms} {}",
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
    if W::Way::EVENS.is_some() { 50 } else { NO_END }
}

/// Whether tasks have changed the CPU, or not, as the way says.
fn moves_fit<W: Sharing>(ran: &Ran, cpus: usize, tasks: usize) -> bool {
    match W::Way::QUEUES {
        Queues::One => ran.moves > 0 || cpus == 1 || tasks <= cpus,
        Queues::Each => ran.moves == 0 || W::Way::TAKES.is_some() || W::Way::EVENS.is_some(),
    }
}

/// How many tries a run makes, without KVM and with it, where those are left out that could damage more than
/// numbers. A way that somebody forgets, or a loop over nothing, would be a good boot otherwise. Whoever adds
/// a try changes the numbers here. 0: nobody has looked at a boot with so many CPUs.
fn should_be() -> u64 {
    let of = match (wake::there(), RUN) {
        (1, "stacks") => [40, 32],
        (2, "stacks") => [127, 111],
        (3, "stacks") => [199, 175],
        (4 | 8, "stacks") => [262, 230],
        (1, "queues") => [69, 57],
        (2, "queues") => [190, 166],
        (3, "queues") => [303, 267],
        (4 | 8, "queues") => [408, 360],
        (1, "sleeping") => [14, 14],
        (2, "sleeping") => [42, 42],
        (3, "sleeping") => [67, 67],
        (4, "sleeping") => [88, 88],
        (8, "sleeping") => [109, 109],
        (1, _) => [16, 16],
        (2, _) => [61, 56],
        (3, _) => [94, 87],
        (4, _) => [127, 118],
        (8, _) => [160, 149],
        _ => [0, 0],
    };
    of[usize::from(!cpu::is_emulated())]
}

const RUN: &str = if cfg!(feature = "stacks") {
    "stacks"
} else if cfg!(feature = "queues") {
    "queues"
} else if cfg!(feature = "sleeping") {
    "sleeping"
} else {
    "without_a_name"
};

/// Those of this run. All at once would be more messages than a CPU may send with KVM.
pub fn all() -> bool {
    if cfg!(feature = "paths") {
        // No try. What should come out is in tools/instructions.py.
        paths::print();
        return true;
    }
    let mut tries = Tries {
        made: 0,
        as_expected: 0,
        ended: cpu::now(),
        may_last: false,
    };
    if cfg!(feature = "stacks") {
        ways::with_one_queue(&mut tries);
        steps::with_one_queue(&mut tries);
    } else if cfg!(feature = "queues") {
        ways::with_own_queues(&mut tries);
        steps::with_own_queues(&mut tries);
    } else if cfg!(feature = "sleeping") {
        sleeping::all(&mut tries);
    } else {
        // In `registers` nothing is `Watched`, so that comes last.
        wakeups::all(&mut tries);
        interrupts::all(&mut tries);
        steps::all(&mut tries);
        registers::all(&mut tries);
    }
    let should_be = should_be();
    println!(
        "TRIES {} as_expected={} should_be={should_be} run={RUN}",
        tries.made, tries.as_expected
    );
    if should_be == 0 {
        println!(
            "NO_NUMBER for {} CPUs: how many tries there should be is not known, so this boot does not count. \
             That is not a try that has failed",
            wake::there()
        );
    }
    tries.made == tries.as_expected && tries.made == should_be
}
