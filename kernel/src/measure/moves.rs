// SPDX-License-Identifier: GPL-2.0-or-later
//! A task reads memory of its own after it has moved to another CPU: one word of every 64 bytes, and each says where the
//! next one is, so that no read can begin before the one before has ended. A second pass right after that has all of it
//! near. Both looks at the clock are on the new CPU.
//!
//! A task on each of the two CPUs wakes the one that moves there, and it runs where it is woken. These two are always
//! busy, and so are the CPUs between them, or they would take a task. So there is no halt and no message in it.

use core::arch::asm;
use core::arch::x86_64::__cpuid;
use core::cell::UnsafeCell;
use core::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use super::turns::{Ends, block_from};
use super::{Block, Measured, Value};
use crate::cpu;
use crate::tasks::{self, Begin, NO_END, TakingHalf};

const ROUNDS: u32 = 5;
const LARGEST_KIB: usize = 4096;
const LINES_OF_A_KIB: usize = 1024 / 64;
/// Before those that count, in each round.
const BEFORE: usize = 2;
const MOST_TRIES: usize = 200;

/// What a cache holds in one piece.
#[repr(align(64))]
struct Line {
    next: AtomicU64,
    written: AtomicU64,
}

static MEMORY: [Line; LARGEST_KIB * LINES_OF_A_KIB] = [const {
    Line {
        next: AtomicU64::new(0),
        written: AtomicU64::new(0),
    }
}; LARGEST_KIB * LINES_OF_A_KIB];

#[derive(Clone, Copy, PartialEq)]
enum How {
    /// The task does not leave the new CPU, and has written the memory there.
    Stays,
    /// The same, but it sleeps before, and is woken there.
    Back,
    /// As `Back`, but the memory was in no cache, and the task has read it there.
    ReadBack,
    /// The old CPU has read the memory. It was in no cache before, otherwise the new one would still have it from the
    /// last time.
    Read,
    /// The old CPU has written it.
    Written,
}

/// Visits every line once and ends where it began: that is so for a power of two lines, a factor that is 1 modulo 4, and
/// an odd number that is added.
fn make_chain(memory: &[Line]) {
    for (number, line) in memory.iter().enumerate() {
        let next = (number * 1_664_525 + 1_013_904_223) % memory.len();
        line.next.store(next as u64, Relaxed);
    }
}

/// Returns the sum of the numbers of all lines that it has visited.
#[inline(never)]
fn read(memory: &[Line]) -> u64 {
    let [mut line, mut sum] = [0; 2];
    for _ in 0..memory.len() {
        line = memory[line as usize].next.load(Relaxed);
        sum += line;
    }
    sum
}

fn write(memory: &[Line]) {
    for line in memory {
        line.written.store(line.written.load(Relaxed) + 1, Relaxed);
    }
}

/// Whether CLFLUSH is there, and takes as much as a `Line` at a time.
fn can_flush() -> bool {
    const CLFSH: u32 = 1 << 19;

    let features = __cpuid(1);
    features.edx & CLFSH != 0 && (features.ebx >> 8 & 0xff) * 8 == size_of::<Line>() as u32
}

/// Out of the caches of all CPUs. Waits until all of it is done.
fn flush(memory: &[Line]) {
    for line in memory {
        // SAFETY: what is in memory stays the same.
        unsafe { asm!("clflush [{}]", in(reg) line, options(nostack, preserves_flags)) };
    }
    // SAFETY: no effect but on the order.
    unsafe { asm!("mfence", options(nostack, preserves_flags)) };
}

/// Steps of the clock of both passes, of each try. Written by the one task, and read when it has ended.
struct Passes(UnsafeCell<[[u64; 2]; BEFORE + MOST_TRIES]>);

// SAFETY: as above.
unsafe impl Sync for Passes {}

impl Passes {
    fn put(&self, number: usize, passes: [u64; 2]) {
        // SAFETY: as above.
        unsafe { (*self.0.get())[number] = passes };
    }
}

fn moves(measured: &mut Measured, kib: usize, [from, to]: [usize; 2], how: How) {
    let is_read = matches!(how, How::Read | How::ReadBack);
    if is_read && !can_flush() {
        measured.check(false, "CLFLUSH is not there, or has lines of another size");
        return;
    }
    let memory = &MEMORY[..kib * LINES_OF_A_KIB];
    let tries = BEFORE + tries_of(kib);
    let passes = Passes(UnsafeCell::new([[0; 2]; BEFORE + MOST_TRIES]));
    let [reads_all, is_there] = [const { AtomicBool::new(true) }; 2];
    // The number of the last sleep of the task that moves after which another one has run on the same CPU. So that one
    // has left it.
    let left = AtomicU64::new(0);
    let does_move = matches!(how, How::Read | How::Written);
    let home = if does_move { from } else { to };

    let moves = |during: &super::turns::During| {
        let is_on = |cpu| {
            if cpu::this().number() != cpu {
                is_there.store(false, Relaxed);
            }
        };
        make_chain(memory);
        let expected = (memory.len() * (memory.len() - 1) / 2) as u64;
        for number in 0..tries {
            is_on(home);
            if is_read {
                flush(memory);
                read(memory);
            } else {
                write(memory);
            }
            if how != How::Stays {
                tasks::sleep::<TakingHalf>();
            }
            let begin = cpu::now_in_order();
            let first = read(memory);
            let between = cpu::now_in_order();
            let second = read(memory);
            let end = cpu::now_in_order();
            is_on(to);
            if [first, second] != [expected; 2] {
                reads_all.store(false, Relaxed);
            }
            passes.put(
                number,
                [between.saturating_sub(begin), end.saturating_sub(between)],
            );
            if does_move {
                tasks::sleep::<TakingHalf>();
            }
        }
        during.ends();
    };
    // Gets a CPU only when the task that moves has gone to sleep there, as its turn has no end.
    let wakes = |during: &super::turns::During, first: usize, step: usize| {
        for number in (first..=tries * step).step_by(step) {
            while left.load(Acquire) < number as u64 {
                core::hint::spin_loop();
            }
            tasks::wake::<TakingHalf>(0);
            tasks::give_up::<TakingHalf>();
            left.store(number as u64 + 1, Release);
        }
        while during.goes_on() {
            core::hint::spin_loop();
        }
    };
    let helpers = match how {
        How::Stays => 0,
        How::Back | How::ReadBack => 1,
        _ => 2,
    };
    let cpus = to.max(home) + 1;
    let others = (0..cpus).filter(|cpu| *cpu != home && !(does_move && *cpu == to));
    let begin = Begin {
        cpus,
        tasks: 1 + helpers + others.clone().count(),
        on: &|task| match task {
            0 | 1 if task <= helpers => home,
            2 if helpers == 2 => to,
            _ => others
                .clone()
                .nth(task - 1 - helpers)
                .expect("one for each"),
        },
    };
    let sent = block_from::<TakingHalf>(
        measured,
        &begin,
        begin.tasks,
        NO_END,
        Ends::ByFirstTask,
        |during, task| {
            if task == 0 {
                moves(during);
            } else if task > helpers {
                while during.goes_on() {
                    core::hint::spin_loop();
                }
            } else if task == 1 {
                left.store(1, Release);
                let step = if does_move { 2 } else { 1 };
                wakes(during, step, step);
            } else {
                wakes(during, 1, 2);
            }
        },
    );

    for [first, second] in &passes.0.into_inner()[BEFORE..tries] {
        measured.series(0).add(*first as i64);
        measured.series(1).add(*second as i64);
    }
    let expected = if does_move { 2 * tries as u64 } else { 0 };
    measured.check(
        is_there.into_inner(),
        "the task was not on the CPU it should be on",
    );
    measured.check(
        measured.moves == expected,
        "not as many moves as there should be",
    );
    measured.check(sent == 0, "a CPU was called, and all were busy");
    measured.check(
        reads_all.into_inner(),
        "a pass has not read every line once",
    );
    measured.value("cpu_before", Value::Number(home as u64));
    measured.value("cpu_after", Value::Number(to as u64));
    measured.value("lines", Value::Number(memory.len() as u64));
}

/// In each round.
const fn tries_of(kib: usize) -> usize {
    match kib {
        0..=32 => MOST_TRIES,
        33..=256 => 60,
        257..=1024 => 20,
        _ => 10,
    }
}

const fn of(name: &'static str, cpus: usize, run: fn(&mut Measured, &super::Conditions)) -> Block {
    Block {
        name,
        rounds: ROUNDS,
        cpus,
        busy: 0,
        series: &["first_ns", "second_ns"],
        earlier: None,
        messages: 0,
        run,
    }
}

macro_rules! moves {
    ($($kib:literal)+) => {
        [$([
            moves!(one $kib, 0, 1, "stays", How::Stays),
            moves!(one $kib, 0, 1, "stays_again", How::Stays),
            moves!(one $kib, 0, 1, "back", How::Back),
            moves!(one $kib, 0, 1, "read", How::Read),
            moves!(one $kib, 0, 1, "written", How::Written),
            moves!(one $kib, 0, 5, "written", How::Written),
            moves!(one $kib, 3, 6, "written", How::Written),
        ]),+]
    };
    (one $kib:literal, $from:literal, $to:literal, $name:literal, $how:expr) => {
        of(
            concat!("MOVES kib=", $kib, " from=", $from, " to=", $to, " how=", $name),
            $to + 1,
            |measured, _| moves(measured, $kib, [$from, $to], $how),
        )
    };
}

const BLOCKS: [[Block; 7]; 5] = moves! { 4 32 256 1024 4096 };

pub const MOVES: &[Block] = BLOCKS.as_flattened();

/// For the two largest sizes only.
pub const READ_BACK: &[Block] = &[
    moves!(one 1024, 0, 1, "read_back", How::ReadBack),
    moves!(one 4096, 0, 1, "read_back", How::ReadBack),
];
