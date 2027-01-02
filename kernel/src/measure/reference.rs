// SPDX-License-Identifier: GPL-2.0-or-later
//! What all CPUs do at once without any task: multiplications in pieces, and a look at the clock after each. It says how
//! fast they are right now, and how often and for how long each was taken away.

use core::cell::UnsafeCell;
use core::sync::atomic::{
    AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed},
};

use super::{LIMIT_US, work};
use crate::cpu::{self, MOST};
use crate::{apic, run};

pub const FOR_US: u64 = if super::IS_FEWER { 500_000 } else { 2_000 };
/// With 1 us the look at the clock would be 2 % of a piece. Two gaps in one piece count as one.
pub const PIECE_US: u64 = 10;
/// A piece that takes so much longer than most was interrupted.
const GAP_US: u64 = 2;
/// Twice as many as there is time for.
const MOST_PIECES: usize = (2 * FOR_US / PIECE_US) as usize;

#[derive(Clone, Copy)]
pub struct Reference {
    /// Rounds of `work` in a ms, of the fastest CPU. Of each CPU it is that of its median piece, so that a gap does not
    /// change it. In some of these blocks with KVM a part of the CPUs had 0.8 of the speed of the others. The mean would
    /// say then that all are slower.
    pub speed: u64,
    /// Of the slowest one.
    pub speed_least: u64,
    /// Of all CPUs together.
    pub gaps: u64,
    pub gaps_steps: u64,
}

impl Reference {
    pub fn is_like(&self, other: &Self, hundredths: u64) -> bool {
        self.speed.abs_diff(other.speed) * 100 <= hundredths * self.speed.max(other.speed)
    }

    pub fn steps_of_1000_rounds(&self) -> u64 {
        1000 * apic::from_us(1000) / self.speed.max(1)
    }
}

/// Of one CPU, in steps of the clock.
struct Pieces(UnsafeCell<[u32; MOST_PIECES]>);

// SAFETY: each CPU uses only its own.
unsafe impl Sync for Pieces {}

static PIECES: [Pieces; MOST] = [const { Pieces(UnsafeCell::new([0; MOST_PIECES])) }; MOST];

/// With the first CPUs only, if they are not `there`.
pub fn block(rounds: u64, there: usize) -> Reference {
    let all: [usize; MOST] = core::array::from_fn(|number| number);
    let [fastest, gaps, gaps_steps, come] = [const { AtomicU64::new(0) }; 4];
    let speed_least = AtomicU64::new(u64::MAX);
    run::on(&all[..there], "reference", LIMIT_US, &|place| {
        // SAFETY: the place is the number of this CPU, and a run is over before the next one begins.
        let pieces = unsafe { &mut *PIECES[place].0.get() };
        come.fetch_add(1, AcqRel);
        while come.load(Acquire) < there as u64 {
            core::hint::spin_loop();
        }
        let mut count = 0;
        let begin = cpu::now_in_order();
        let end = begin + apic::from_us(FOR_US);
        let mut last = begin;
        while last < end && count < MOST_PIECES {
            work(rounds);
            let now = cpu::now_in_order();
            pieces[count] = u32::try_from(now.saturating_sub(last)).unwrap_or(u32::MAX);
            count += 1;
            last = now;
        }
        let pieces = &mut pieces[..count];
        let median = u64::from(*pieces.select_nth_unstable(count / 2).1).max(1);
        let too_long = median + apic::from_us(GAP_US);
        let taken = pieces.iter().map(|piece| u64::from(*piece));
        let (number, steps) = taken
            .filter(|piece| *piece > too_long)
            .fold((0, 0), |(number, steps), piece| {
                (number + 1, steps + piece - median)
            });
        let speed = rounds * apic::from_us(1000) / median;
        fastest.fetch_max(speed, Relaxed);
        speed_least.fetch_min(speed, Relaxed);
        gaps.fetch_add(number, Relaxed);
        gaps_steps.fetch_add(steps, Relaxed);
    });
    Reference {
        speed: fastest.into_inner(),
        speed_least: speed_least.into_inner(),
        gaps: gaps.into_inner(),
        gaps_steps: gaps_steps.into_inner(),
    }
}
