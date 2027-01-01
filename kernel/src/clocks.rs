// SPDX-License-Identifier: GPL-2.0-or-later
//! How far the clock of each CPU is from that of the first one, while both do nothing but compare them.
//!
//! That holds until one of the two halts or is taken away. With KVM its clock can be ahead of all others
//! after that, until it has halted for longer than it is ahead: docs/clocks.md. In 7 of 9000 short tries a
//! CPU read a time that another one had written before and that its own clock had not reached, by 3 us to
//! 2 ms. The comparison showed less than 1 us in the same boots. So no try takes times from two CPUs where
//! a short one decides.

use core::sync::atomic::{
    AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use crate::cpu::now_in_order;
use crate::{apic, run, wake};

/// The shortest turn is 50 us. Clocks that are further apart than this all the time are not one clock.
const MOST_APART_US: u64 = 10;

pub struct Apart {
    /// The largest difference that one of them can have, in steps of the time stamp counter.
    pub most: u64,
    /// Whether that is little, and all went on evenly.
    pub is_good: bool,
}

/// Alternately the first CPU looks at its clock, the other one at its own, and the first one again. The
/// look of the other one lies between the two, so each round limits the difference on both sides. Of all
/// rounds the tightest limits count. Called by the first CPU, with interrupts off. Prints a line for each if it
/// `says` so.
pub fn compare(says: bool) -> Apart {
    let mut all = Apart {
        most: 0,
        is_good: true,
    };
    for other in 1..wake::there() {
        let [low, high] = compare_with(other);
        // In steps the other clock is at least `low` and at most `high` before the first one. If no number
        // is left, one of them did not go on evenly meanwhile.
        let most = low.unsigned_abs().max(high.unsigned_abs());
        let is_good = low <= high && most <= apic::from_us(MOST_APART_US);
        all.is_good &= is_good;
        all.most = all.most.max(most);
        if !says {
            continue;
        }
        println!(
            "CLOCKS cpu={other} ahead_of_the_first_by_ns={}..{} {}",
            in_ns(low),
            in_ns(high),
            if is_good { "ok" } else { "NOT_EXPECTED" }
        );
    }
    all
}

fn in_ns(steps: i64) -> i64 {
    apic::to_ns(steps.unsigned_abs()) as i64 * steps.signum()
}

fn compare_with(other: usize) -> [i64; 2] {
    const ROUNDS: u64 = 500;
    const LIMIT_US: u64 = 5_000_000;

    /// A line for each direction. The number of the round, and the time of the other one.
    #[repr(align(128))]
    struct Line(AtomicU64);
    let [asked, answered, time] = [const { Line(AtomicU64::new(0)) }; 3];
    let [low, high] = [const { Line(AtomicU64::new(0)) }; 2];
    run::on(&[0, other], "clocks", LIMIT_US, &|place| {
        if place == 1 {
            for round in 1..=ROUNDS {
                while asked.0.load(Acquire) < round {
                    core::hint::spin_loop();
                }
                time.0.store(now_in_order(), Relaxed);
                answered.0.store(round, Release);
            }
            return;
        }
        let mut limits = [i64::MIN, i64::MAX];
        for round in 1..=ROUNDS {
            let before = now_in_order();
            asked.0.store(round, Release);
            while answered.0.load(Acquire) < round {
                core::hint::spin_loop();
            }
            let after = now_in_order();
            let its = time.0.load(Relaxed);
            limits[0] = limits[0].max(its.wrapping_sub(after) as i64);
            limits[1] = limits[1].min(its.wrapping_sub(before) as i64);
        }
        low.0.store(limits[0] as u64, Relaxed);
        high.0.store(limits[1] as u64, Relaxed);
    });
    [low, high].map(|limit| limit.0.load(Relaxed) as i64)
}
