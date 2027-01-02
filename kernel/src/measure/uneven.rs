// SPDX-License-Identifier: GPL-2.0-or-later
//! Tasks of different lengths, all started by one task when all other CPUs have halted. How long it takes until the last
//! one is done, beside the best that is possible: all work, divided by what the CPUs do together in the reference block.

use core::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Relaxed},
};

use smp_scheduling::way::{Both, EveningOut, Fixed, OneQueue, Queues, Taking, Way};

use super::turns::{Ends, Own, block_from, named};
use super::{Block, Conditions, Measured, QUIET, TURN_US, Value, work};
use crate::cpu::{self, InterruptsOff, MOST};
use crate::tasks::{self, Begin, OneQueueAgain, Sharing, TakingHalf};
use crate::{apic, wake};

const ROUNDS: u32 = 5;
/// The kernel has no more. The first one starts the others, gives up, and is the last one in the queue.
const TASKS: usize = 32;
/// How many, and for how many ms each works alone. If one were longer than all work divided by the CPUs, it alone would
/// be the result.
const LENGTHS: [(usize, u64); 4] = [(16, 2), (8, 5), (4, 12), (4, 25)];
/// A CPU says so often when it has worked last.
const PIECE_NS: u64 = 100_000;
/// For that long all others halt before it begins.
const PAUSE_US: u64 = 1_000;

/// In the order in which they are started. The first task comes last.
const fn lengths(long_first: bool) -> [u64; TASKS] {
    let mut all = [0; TASKS];
    let [mut kind, mut place] = [0; 2];
    while kind < LENGTHS.len() {
        let mut number = 0;
        while number < LENGTHS[kind].0 {
            let started = if long_first { TASKS - 1 - place } else { place };
            all[(started + 1) % TASKS] = LENGTHS[kind].1;
            number += 1;
            place += 1;
        }
        kind += 1;
    }
    assert!(place == TASKS, "another number of tasks");
    all
}

fn uneven<W: Sharing, const LONG_FIRST: bool>(measured: &mut Measured, conditions: &Conditions) {
    let cpus = wake::there();
    let in_a_ms = conditions.rounds_in(1_000_000);
    let piece = conditions.rounds_in(PIECE_NS).max(1);
    let lengths = const { lengths(LONG_FIRST) }.map(|ms| ms * in_a_ms);
    let [halted, worked_last] = [Own::each(), Own::each()];
    let worked = AtomicU64::new(0);
    let done = AtomicUsize::new(0);
    let were_free = AtomicBool::new(true);

    let starts_all = |during: &super::turns::During| {
        // With one queue any CPU can have taken this task. It is alone, so it stays there.
        let here = cpu::this().number();
        while !(0..cpus).all(|cpu| cpu == here || tasks::halts(cpu)) {
            core::hint::spin_loop();
        }
        let end = cpu::now() + apic::from_us(PAUSE_US);
        while cpu::now() < end {
            core::hint::spin_loop();
        }
        // The halts that go on are counted until now by the clock of this CPU. A few us of some 10 ms.
        for (cpu, halted) in halted.iter().enumerate().take(cpus) {
            halted.0.store(tasks::halted(cpu), Relaxed);
        }
        during.begins_now();
        for number in 1..TASKS {
            if !tasks::claim::<W>(number) {
                were_free.store(false, Relaxed);
                during.ends_now();
                return;
            }
            tasks::start_claimed::<W>(number, here);
        }
        tasks::give_up::<W>();
    };
    let begin = Begin {
        cpus,
        tasks: 1,
        on: &|_| 0,
    };
    block_from::<W>(
        measured,
        &begin,
        TASKS,
        TURN_US,
        Ends::ByFirstTask,
        |during, task| {
            if task == 0 {
                starts_all(during);
            }
            let mut left = lengths[task];
            while left > 0 {
                let now = left.min(piece);
                work(now);
                left -= now;
                worked.fetch_add(now, Relaxed);
                let _off = InterruptsOff::new();
                let here = cpu::this().number();
                worked_last[here].0.store(cpu::now(), Relaxed);
            }
            if done.fetch_add(1, AcqRel) + 1 == TASKS {
                during.ends_now();
            }
        },
    );

    let all: u64 = lengths.iter().sum();
    measured.check(were_free.into_inner(), "a number was not free");
    measured.check(worked.into_inner() == all, "not as much work as was given");
    let stays = matches!(W::Way::QUEUES, Queues::Each)
        && W::Way::TAKES.is_none()
        && W::Way::EVENS.is_none();
    measured.check(
        (measured.moves == 0) == stays,
        "tasks have moved, or none has, and the way is another one",
    );
    let best = all * conditions.work / 1000 / cpus as u64;
    measured.check_time(
        measured.took * 100 >= best * (100 - QUIET),
        "faster than the best that is possible",
    );
    // All CPUs are awake again, so each of these is a sum by one clock.
    let halted = (0..cpus)
        .map(|cpu| tasks::halted(cpu).saturating_sub(halted[cpu].0.load(Relaxed)))
        .sum::<u64>();
    // 0 if a CPU has had nothing.
    let done_first = worked_last[..cpus]
        .iter()
        .map(|last| last.0.load(Relaxed).saturating_sub(measured.began))
        .min();
    measured.value("best_ns", Value::Steps(best as i64));
    measured.value("took_ns", Value::Steps(measured.took as i64));
    measured.value("halted_ns", Value::Steps(halted as i64));
    measured.value(
        "done_first_ns",
        Value::Steps(done_first.unwrap_or(0) as i64),
    );
    measured.value("speed_first", Value::Number(conditions.speed_of_first));
}

macro_rules! uneven {
    ($($way:ty: $name:literal)+) => {
        [$([
            uneven!(one $way, $name, "short", false),
            uneven!(one $way, $name, "long", true),
        ]),+]
    };
    (one $way:ty, $name:literal, $first:literal, $long_first:literal) => {
        Block {
            name: named::<$way>($name, concat!("UNEVEN way=", $name, " first=", $first)),
            rounds: ROUNDS,
            cpus: MOST,
            busy: 0,
            series: &[],
            earlier: None,
            messages: 2_000,
            run: uneven::<$way, $long_first>,
        }
    };
}

const BLOCKS: [[Block; 2]; 7] = uneven! {
    OneQueue: "one_queue"
    OneQueueAgain: "one_queue_again"
    Fixed: "fixed"
    Taking: "taking"
    TakingHalf: "taking_half"
    EveningOut: "evening_out"
    Both: "both"
};

pub const UNEVEN: &[Block] = BLOCKS.as_flattened();
/// The short ones first.
pub const FEWER: [Block; 7] = {
    const ROUNDS: u32 = 2;
    [
        BLOCKS[0][0].again_with(ROUNDS),
        BLOCKS[1][0].again_with(ROUNDS),
        BLOCKS[2][0].again_with(ROUNDS),
        BLOCKS[3][0].again_with(ROUNDS),
        BLOCKS[4][0].again_with(ROUNDS),
        BLOCKS[5][0].again_with(ROUNDS),
        BLOCKS[6][0].again_with(ROUNDS),
    ]
};
