// SPDX-License-Identifier: GPL-2.0-or-later
//! Brings two CPUs, or a CPU and its timer, to the same moment again and again.

use core::sync::atomic::{
    AtomicI64, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use crate::cpu;

/// How long a task that answers may take, far longer than it does. After that whoever waits looks why: it
/// was not woken, or the machine underneath has taken its CPU away. That was seen to last 170 ms.
pub const NO_ANSWER_US: u64 = 50_000;
/// After so many that were not woken a try has shown what it can. And so many it needs if it has to go wrong:
/// a CPU that the machine underneath takes away for longer than `NO_ANSWER_US` can look like one.
pub const ENOUGH: u64 = 3;

/// For two CPUs that have to meet at a moment that is shorter than the steps of the clock.
pub fn work(steps: i64) {
    (0..steps).for_each(|number| {
        core::hint::black_box(number);
    });
}

/// For a round with two CPUs: one tells how much later than the other one it comes, in steps of `work`, or
/// if it is below 0 how much earlier. Both begin to count when the other one has seen that.
#[repr(align(128))]
pub struct Meeting {
    round: AtomicU64,
    later: AtomicI64,
}

impl Meeting {
    pub const fn new() -> Self {
        Meeting {
            round: AtomicU64::new(0),
            later: AtomicI64::new(0),
        }
    }

    pub fn leads(&self, round: u64, later: i64) {
        self.later.store(later, Relaxed);
        self.round.store(round, Release);
        work(later);
    }

    pub fn follows(&self, round: u64) {
        self.follows_and(round, || ());
    }

    /// Does this again and again while it waits.
    pub fn follows_and(&self, round: u64, meanwhile: impl Fn()) {
        while self.round.load(Acquire) < round {
            meanwhile();
            core::hint::spin_loop();
        }
        work(-self.later.load(Relaxed));
    }
}

/// Steers to the moment at which the other CPU does something. The machine underneath can move that by a
/// lot, so the steps grow for as long as all rounds end on the same side of it.
pub struct Edge {
    at: i64,
    step: i64,
    was_late: bool,
}

impl Edge {
    pub const fn new() -> Self {
        Edge {
            at: 0,
            step: 0,
            was_late: false,
        }
    }

    fn least() -> i64 {
        if cpu::is_emulated() { 32 } else { 4 }
    }

    pub fn came(&mut self, late: bool) {
        let least = Self::least();
        self.step = if late == self.was_late {
            self.step * 2
        } else {
            self.step / 4
        };
        self.step = self.step.clamp(least, 1024 * least);
        self.was_late = late;
        self.at += if late { -self.step } else { self.step };
    }

    /// A little to both sides of the edge, in another order than that of the rounds.
    pub fn near(&self, round: u64) -> i64 {
        self.at + (round as i64 * 5 % 9 - 4) * Self::least()
    }
}

/// Of a try that steers, at most. Those that have to go wrong have done so `ENOUGH` times after 4700 rounds at
/// the latest, mostly after some hundred. On a slow machine `waker_goes_on` ends after half of them.
pub const MOST_ROUNDS: u64 = 10_000;
