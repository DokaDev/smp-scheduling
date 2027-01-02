// SPDX-License-Identifier: GPL-2.0-or-later
//! Single tries of a whole boot, in steps of the clock.

const MOST: usize = 2_000;

pub struct Series {
    tries: [i32; MOST],
    count: usize,
    /// Where those of this round begin.
    round: usize,
}

impl Series {
    pub const NEW: Self = Self {
        tries: [0; MOST],
        count: 0,
        round: 0,
    };

    pub fn begin_round(&mut self) {
        self.round = self.count;
    }

    /// The round is made again.
    pub fn forget_round(&mut self) {
        self.count = self.round;
    }

    /// Steps that do not fit are far longer than anything that is measured here, and stay the longest.
    pub fn add(&mut self, steps: i64) {
        let steps = steps.clamp(i64::from(i32::MIN), i64::from(i32::MAX));
        self.tries[self.count] = steps as i32;
        self.count += 1;
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn median_of_round(&mut self) -> i64 {
        at(&mut self.tries[self.round..self.count], 50)
    }

    pub fn median_of_all(&mut self) -> i64 {
        self.of_all(50)
    }

    pub fn of_all(&mut self, hundredths: usize) -> i64 {
        at(&mut self.tries[..self.count], hundredths)
    }
}

/// So many hundredths of them are not above it. Changes their order, which says nothing here.
fn at(tries: &mut [i32], hundredths: usize) -> i64 {
    if tries.is_empty() {
        return 0;
    }
    let place = (tries.len() * hundredths).div_ceil(100).max(1) - 1;
    i64::from(*tries.select_nth_unstable(place).1)
}
