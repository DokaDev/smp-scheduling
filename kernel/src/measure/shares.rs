// SPDX-License-Identifier: GPL-2.0-or-later
//! One task more than CPUs, and none gives up. Which part of the time each has had, after 0.1 s and after 1 s of the same
//! run. Each counts pieces of work as well: a task that stays on a slow CPU has less work in the same time.

use core::cell::UnsafeCell;
use core::sync::atomic::{
    AtomicBool, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

use smp_scheduling::way::{EveningOut, Fixed, OneQueue, Queues, Taking, Way};

use super::turns::{During, Ends, Own, SoFar, block, named};
use super::{Block, Conditions, Counters, Measured, QUIET, TURN_US, Value, work};
use crate::apic;
use crate::cpu::{self, InterruptsOff, MOST};
use crate::tasks::{self, EveningOutBy, OneQueueAgain, Sharing, Timed};

const AFTER_US: [u64; 2] = [100_000, 1_000_000];
const PIECE_NS: u64 = 10_000;
const MOST_TASKS: usize = MOST + 1;
/// The part of a task if all have the same, in hundredths of a percent.
const EQUAL: u64 = 10_000;

/// What one task has read at one of these times.
struct Moment {
    so_far: SoFar,
    counters: Counters,
    /// Of each task, since the start of the run.
    ran: [u64; MOST_TASKS],
    pieces: [u64; MOST_TASKS],
    timers: apic::Timers,
    latest_timer: u64,
    together: u64,
}

impl Moment {
    fn now(during: &During, pieces: &[Own]) -> Self {
        Self {
            so_far: during.so_far(),
            counters: Counters::now(),
            ran: core::array::from_fn(tasks::ran_of),
            pieces: core::array::from_fn(|task| pieces[task].0.load(Relaxed)),
            timers: apic::timers(),
            latest_timer: apic::latest_timer(),
            together: tasks::together_so_far(),
        }
    }
}

/// At the beginning and at both times.
struct Moments(UnsafeCell<[Option<Moment>; 3]>);

// SAFETY: one task writes each of them, and they are read after the run.
unsafe impl Sync for Moments {}

impl Moments {
    /// # Safety
    /// Nobody else uses this one before the run is over.
    unsafe fn put(&self, number: usize, moment: Moment) {
        // SAFETY: the caller answers for it.
        unsafe { (*self.0.get())[number] = Some(moment) };
    }
}

fn shares<W: Sharing, const CPUS: usize>(measured: &mut Measured, conditions: &Conditions) {
    let tasks = CPUS + 1;
    let piece = conditions.rounds_in(PIECE_NS).max(1);
    let pieces: [Own; MOST_TASKS] = [const { Own::new() }; MOST_TASKS];
    let moments = Moments(UnsafeCell::new([const { None }; 3]));
    let is_taken = [const { AtomicBool::new(false) }; 2];
    let passed = AtomicUsize::new(0);
    let before = Counters::now();
    block::<W>(
        measured,
        [CPUS, tasks],
        TURN_US,
        Ends::ByFirstTask,
        |during, task| {
            if task == 0 {
                let _off = InterruptsOff::new();
                // SAFETY: the first task alone.
                unsafe { moments.put(0, Moment::now(during, &pieces)) };
            }
            loop {
                work(piece);
                pieces[task].add(1);
                let number = passed.load(Acquire);
                let Some(after) = AFTER_US.get(number) else {
                    return;
                };
                if cpu::now().saturating_sub(during.began()) < apic::from_us(*after) {
                    continue;
                }
                // So that all of it is from one moment.
                let _off = InterruptsOff::new();
                if is_taken[number].swap(true, Relaxed) {
                    continue;
                }
                // SAFETY: nobody else has found that word false.
                unsafe { moments.put(number + 1, Moment::now(during, &pieces)) };
                if number + 1 == AFTER_US.len() {
                    during.ends_now();
                }
                passed.store(number + 1, Release);
            }
        },
    );

    let [Some(first), Some(early), Some(late)] = moments.0.into_inner() else {
        measured.check(false, "a time has not been read");
        return;
    };
    let latest = early.latest_timer.max(late.latest_timer);
    let mut row = Measured::NEW;
    print_shares(&mut row, [&first, &early], early.latest_timer, tasks);
    let counters = early.counters.since(before);
    row.ended_by = "time";
    row.took = early.so_far.took;
    row.moves = early.so_far.moves;
    row.halts = early.so_far.halts;
    row.turns = early.so_far.turns;
    row.sent_around = counters.sent.saturating_sub(early.so_far.sent);
    **measured
        .earlier
        .as_mut()
        .expect("the block has a second row") = (row, counters);

    let [least, most, sum] = print_shares(measured, [&first, &late], latest, tasks);
    measured.ended_by = "time";
    let evens = W::Way::EVENS.is_some();
    let stays = matches!(W::Way::QUEUES, Queues::Each) && W::Way::TAKES.is_none() && !evens;
    measured.check(
        !stays || measured.moves == 0,
        "a task has moved to another queue",
    );
    // Who compares can take the only task of another CPU.
    measured.check(evens || measured.halts == 0, "a CPU had nothing to do");
    let is_near = |part: u64, expected: u64| part.abs_diff(expected) * 100 <= expected * QUIET;
    // However fast the CPUs are: a task that computes has its CPU also while the computer underneath has taken that away.
    measured.check(
        is_near(
            sum,
            late.counters.time.saturating_sub(first.counters.time) * CPUS as u64,
        ),
        "the times of all tasks are not that of the CPUs",
    );
    // What comes out with these two is known beforehand.
    if matches!(W::Way::QUEUES, Queues::One) {
        measured.check_time(
            is_near(least, EQUAL) && is_near(most, EQUAL),
            "one queue, and the parts are not equal",
        );
    } else if stays {
        let alone = EQUAL * tasks as u64 / CPUS as u64;
        measured.check_time(
            is_near(least, alone / 2) && is_near(most, alone),
            "the parts are not those of fixed queues",
        );
    }
}

/// Between the two moments. Returns the least and the most time of a task, and the sum of all in steps of the clock.
fn print_shares(
    measured: &mut Measured,
    [from, to]: [&Moment; 2],
    latest_timer: u64,
    tasks: usize,
) -> [u64; 3] {
    let parts = |of: fn(&Moment) -> &[u64; MOST_TASKS]| {
        let each = || (0..tasks).map(|task| of(to)[task].saturating_sub(of(from)[task]));
        let sum: u64 = each().sum();
        let part = |one: Option<u64>| EQUAL * one.unwrap_or(0) * tasks as u64 / sum.max(1);
        [part(each().min()), part(each().max()), sum]
    };
    let [least, most, sum] = parts(|moment| &moment.ran);
    let [pieces_least, pieces_most, _] = parts(|moment| &moment.pieces);
    let late = to.timers.late - from.timers.late;
    let in_time = to.timers.in_time - from.timers.in_time;
    measured.value("task_least", Value::Hundredths(least));
    measured.value("task_most", Value::Hundredths(most));
    measured.value("pieces_least", Value::Hundredths(pieces_least));
    measured.value("pieces_most", Value::Hundredths(pieces_most));
    measured.value("late_ns", Value::Steps((late / in_time.max(1)) as i64));
    measured.value("late_most", Value::Steps(latest_timer as i64));
    measured.value("together", Value::Number(to.together - from.together));
    [least, most, sum]
}

macro_rules! shares {
    ($($way:ty: $name:literal)+) => {
        [$([
            shares!(one $way, $name, 3, 2, 2),
            shares!(one $way, $name, 9, 8, 1),
        ]),+]
    };
    (one $way:ty, $name:literal, $tasks:literal, $cpus:literal, $rounds:literal) => {
        Block {
            name: named::<$way>($name, concat!(
                "SHARES way=", $name, " tasks=", $tasks, " cpus=", $cpus, " after_ms=1000"
            )),
            rounds: $rounds,
            cpus: $cpus,
            busy: 0,
            series: &[],
            earlier: Some(concat!(
                "SHARES way=", $name, " tasks=", $tasks, " cpus=", $cpus, " after_ms=100"
            )),
            messages: 2_000,
            run: shares::<$way, $cpus>,
        }
    };
}

const BLOCKS: [[Block; 2]; 7] = shares! {
    Timed<OneQueue>: "one_queue"
    Timed<OneQueueAgain>: "one_queue_again"
    Timed<Fixed>: "fixed"
    Timed<Taking>: "taking"
    Timed<EveningOut>: "evening_out"
    Timed<EveningOutBy<5, 0>>: "evening_out_every_5"
    Timed<EveningOutBy<4, 2>>: "evening_out_every_2_to_6"
};

pub const SHARES: &[Block] = BLOCKS.as_flattened();
