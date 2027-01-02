// SPDX-License-Identifier: GPL-2.0-or-later
//! When the lock of the queue is the limit: each turn works for a time and gives up. The work touches no memory, so that
//! a task moves costs nothing here, and the limit of a real one comes earlier.

use core::sync::atomic::Ordering::Relaxed;

use smp_scheduling::way::{OneQueue, Taking};

use super::turns::{Ends, Own, TASKS_OF_A_CPU, block, check_way, named, print_turns};
use super::{Block, Conditions, Measured, QUIET, Value, work};
use crate::cpu;
use crate::tasks::{self, NO_END, OneQueueAgain, Sharing};

const ROUNDS: u32 = 5;
/// Of `work`, between two looks whether the time is over: about 10 us. What is begun then still counts, 0.1 % of a block at
/// most.
const PIECE_NS: u64 = 10_000;

/// Lengths by chance as the time between two events that do not depend on each other, in 1024ths of their mean: what
/// 64 equally likely parts have in their middle, mixed once.
const CHANCES: [u16; 64] = [
    184, 398, 224, 698, 1602, 2079, 374, 2207, 1172, 1278, 8, 421, 24, 307, 147, 446, 204, 1964,
    1861, 1123, 497, 636, 351, 763, 666, 607, 1529, 3338, 1224, 1032, 329, 1460, 947, 2733, 3864,
    989, 265, 128, 870, 1681, 1335, 833, 1396, 286, 2355, 550, 578, 93, 41, 244, 730, 2527, 908,
    471, 110, 797, 1767, 75, 58, 4996, 523, 165, 2992, 1076,
];

const _: () = {
    let [mut sum, mut place] = [0, 0];
    while place < CHANCES.len() {
        sum += CHANCES[place] as usize;
        place += 1;
    }
    assert!(sum == 1024 * CHANCES.len(), "the mean is another one");
};

fn limit<W: Sharing, const CPUS: usize, const WORK_NS: u64, const BY_CHANCE: bool>(
    measured: &mut Measured,
    conditions: &Conditions,
) {
    let tasks = CPUS * TASKS_OF_A_CPU;
    let for_us = if WORK_NS >= 1_000_000 { 50_000 } else { 10_000 };
    let [mean, piece] = [WORK_NS, PIECE_NS].map(|ns| conditions.rounds_in(ns).max(1));
    let [turns, worked] = [Own::each(), Own::each()];
    block::<W>(
        measured,
        [CPUS, tasks],
        NO_END,
        Ends::AfterUs(for_us),
        |during, task| {
            // Each begins elsewhere, or all would have the same length at the same time.
            let mut lengths = CHANCES.iter().cycle().skip(task * CHANCES.len() / tasks);
            while during.goes_on() {
                let mut rounds = mean;
                if BY_CHANCE {
                    let length = lengths.next().expect("has no end");
                    rounds = mean * u64::from(*length) / 1024;
                }
                // Its turn has no end, so it stays on this CPU until it gives up.
                let here = cpu::this().number();
                while rounds > 0 && during.goes_on() {
                    let now = rounds.min(piece);
                    work(now);
                    rounds -= now;
                    worked[here].add(now);
                }
                tasks::give_up::<W>();
                turns[cpu::this().number()].add(1);
            }
        },
    );
    check_way::<W>(measured, CPUS);
    print_turns(measured, &turns[..CPUS]);
    let rounds: u64 = worked.iter().map(|own| own.0.load(Relaxed)).sum();
    let steps = rounds * conditions.work / 1000;
    measured.value("work_ns", Value::Steps(steps as i64));
    measured.check_time(
        steps * 100 <= measured.took * CPUS as u64 * (100 + QUIET),
        "more work than time",
    );
}

const fn of<W: Sharing, const CPUS: usize, const WORK_NS: u64, const BY_CHANCE: bool>(
    name: &'static str,
) -> Block {
    Block {
        name,
        rounds: ROUNDS,
        cpus: CPUS,
        busy: CPUS,
        series: &[],
        earlier: None,
        messages: 0,
        run: limit::<W, CPUS, WORK_NS, BY_CHANCE>,
    }
}

macro_rules! limit {
    ($($way:ty, $name:literal, $cpus:literal;)+) => {
        [$(
            limit!(works $way, $name, $cpus, false, "no"),
            limit!(works $way, $name, $cpus, true, "yes"),
        )+]
    };
    (works $way:ty, $name:literal, $cpus:literal, $by_chance:literal, $chance:literal) => {
        [
            limit!(one $way, $name, $cpus, 500, $by_chance, $chance),
            limit!(one $way, $name, $cpus, 1000, $by_chance, $chance),
            limit!(one $way, $name, $cpus, 2000, $by_chance, $chance),
            limit!(one $way, $name, $cpus, 5000, $by_chance, $chance),
            limit!(one $way, $name, $cpus, 20000, $by_chance, $chance),
            limit!(one $way, $name, $cpus, 100000, $by_chance, $chance),
            limit!(one $way, $name, $cpus, 1000000, $by_chance, $chance),
        ]
    };
    (one $way:ty, $name:literal, $cpus:literal, $work:literal, $by_chance:literal, $chance:literal) => {
        of::<$way, $cpus, $work, $by_chance>(named::<$way>($name, concat!(
            "LIMIT way=", $name, " cpus=", $cpus, " work=", $work, " chance=", $chance
        )))
    };
}

const BLOCKS: [[Block; 7]; 18] = limit! {
    OneQueue, "one_queue", 1;
    OneQueue, "one_queue", 2;
    OneQueue, "one_queue", 4;
    OneQueue, "one_queue", 8;
    OneQueueAgain, "one_queue_again", 8;
    Taking, "taking", 1;
    Taking, "taking", 2;
    Taking, "taking", 4;
    Taking, "taking", 8;
};

pub const LIMIT: &[Block] = BLOCKS.as_flattened();
