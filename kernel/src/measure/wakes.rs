// SPDX-License-Identifier: GPL-2.0-or-later
//! A task wakes another one: from right before that to the first thing that the other one does. There and back, as with
//! a message. In it is, if the other CPU has halted: the message, the way out of the halt, the end of the interrupt, the
//! look at the queue and the switch.

use core::sync::atomic::{
    AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

use smp_scheduling::way::{OneQueue, Taking};

use super::turns::{Ends, block, named};
use super::{Block, Conditions, Measured, TURN_US, next_by_chance};
use crate::tasks::{self, Loops, NO_END, OneQueueAgain, Sharing, TakingAgain};
use crate::{apic, cpu};

const ROUNDS: u32 = 5;
/// There and back, in each round.
const TRIES: usize = 200;
/// With a halt of 5 ms in front of each, or a turn of 1 ms. With the turn there is no way back.
const FEW_TRIES: usize = 40;
/// Of the same kind, before those that count: how long KVM waits in a loop after a halt depends on the halts before.
const BEFORE: usize = 10;

/// Where the other task has slept.
#[derive(Clone, Copy, PartialEq)]
enum Other {
    SameCpu,
    /// On a CPU that looks for a task in a loop.
    Loops,
    /// On one that has halted for so long.
    Halted(u64),
}

/// Each by the clock of the CPU that writes it.
struct Wakeup {
    /// Right before it. How long the waker was busy with it, and how long until it saw that the other one runs.
    began: AtomicU64,
    paid: AtomicU64,
    answer: AtomicU64,
    /// The first thing that the other one did, and how long its CPU had halted.
    came: AtomicU64,
    halted: AtomicU64,
}

/// What one of the two writes for the other one. In a line of its own.
#[repr(align(128))]
struct Side {
    cpu: AtomicUsize,
    /// Number of the wakeup for which it sleeps, and of the last one that it has had.
    sleeps: AtomicU64,
    runs: AtomicU64,
}

impl Side {
    const fn new() -> Self {
        Self {
            cpu: AtomicUsize::new(0),
            sleeps: AtomicU64::new(0),
            runs: AtomicU64::new(0),
        }
    }
}

impl Wakeup {
    const fn new() -> Self {
        Self {
            began: AtomicU64::new(0),
            paid: AtomicU64::new(0),
            answer: AtomicU64::new(0),
            came: AtomicU64::new(0),
            halted: AtomicU64::new(0),
        }
    }
}

fn wakes<W: Sharing>(measured: &mut Measured, other: Other, tries: usize) {
    let wakeups = [const { Wakeup::new() }; 2 * (BEFORE + TRIES)];
    let wakeups = &wakeups[..2 * (BEFORE + tries)];
    let sides = [const { Side::new() }; 2];
    let cpus = if other == Other::SameCpu { 1 } else { 2 };
    let waits = || match other {
        Other::SameCpu => tasks::give_up::<W>(),
        // Whoever gives up is in a queue for a moment, and then the other CPU can take it.
        _ => core::hint::spin_loop(),
    };
    let sent = block::<W>(
        measured,
        [cpus, 2],
        NO_END,
        Ends::ByFirstTask,
        |during, task| {
            let [own, its] = [&sides[task], &sides[1 - task]];
            for (number, wakeup) in (1..).zip(wakeups) {
                if number % 2 == task as u64 {
                    sleeps::<W>(own, number, wakeup);
                    continue;
                }
                while its.sleeps.load(Acquire) < number {
                    waits();
                }
                wakes_one::<W>(1 - task, its, number, wakeup, other);
            }
            // The last one was for the first task. Until it has counted, no CPU halts.
            if task == 0 {
                during.ends();
            }
            while during.goes_on() {
                waits();
            }
        },
    );

    let of = |word: &AtomicU64| word.load(Relaxed) as i64;
    let counted = &wakeups[2 * BEFORE..];
    for there_and_back in counted.as_chunks::<2>().0 {
        let [there, back] = there_and_back
            .each_ref()
            .map(|one| of(&one.came) - of(&one.began));
        measured.series(0).add((there + back) / 2);
        for one in there_and_back {
            measured.series(1).add(of(&one.paid));
        }
        if other != Other::SameCpu {
            let answers = there_and_back.iter().map(|one| of(&one.answer));
            measured.series(2).add(answers.sum::<i64>() / 2);
            measured.series(3).add((there - back) / 2);
        }
    }
    measured.wakeups = wakeups.len() as u64;
    let expected = match other {
        Other::Halted(_) => measured.wakeups,
        _ => 0,
    };
    measured.check(measured.moves == 0, "a task has moved");
    measured.check(
        measured.halts == expected,
        "not one halt for each wakeup, or one without",
    );
    measured.check(
        sent == expected,
        "not one message for each wakeup, or one without",
    );
    if let Other::Halted(us) = other {
        let least = measured.halts_of(counted.iter().map(|one| of(&one.halted)));
        // The waker waits for so long from its beginning, but by its own clock, and two of them were 6 us apart. So half of
        // it: a halt that is none is far shorter.
        measured.check_time(
            least >= apic::from_us(us) as i64 / 2,
            "a CPU has halted for a shorter time than it should",
        );
    }
}

fn sleeps<W: Sharing>(own: &Side, number: u64, wakeup: &Wakeup) {
    own.cpu.store(cpu::this().number(), Relaxed);
    own.sleeps.store(number, Release);
    tasks::sleep::<W>();
    let now = cpu::now_in_order();
    own.runs.store(number, Release);
    wakeup.came.store(now, Relaxed);
    wakeup.halted.store(tasks::last_halt(), Relaxed);
}

fn wakes_one<W: Sharing>(task: usize, its: &Side, number: u64, wakeup: &Wakeup, other: Other) {
    /// Until the CPU has left the task that sleeps and looks for another one.
    const SETTLES_US: u64 = 5;

    match other {
        Other::SameCpu => (),
        Other::Loops => {
            let end = cpu::now() + apic::from_us(SETTLES_US);
            while cpu::now() < end {
                core::hint::spin_loop();
            }
        }
        // It has run the task since the halt before, so that one is noted as over.
        Other::Halted(us) => {
            let halts = || tasks::halts_since(its.cpu.load(Relaxed));
            while !halts().is_some_and(|began| cpu::now() >= began + apic::from_us(us)) {
                core::hint::spin_loop();
            }
        }
    }
    let began = cpu::now_in_order();
    tasks::wake::<W>(task);
    let paid = cpu::now_in_order();
    wakeup.began.store(began, Relaxed);
    wakeup.paid.store(paid.saturating_sub(began), Relaxed);
    if other == Other::SameCpu {
        return;
    }
    while its.runs.load(Acquire) < number {
        core::hint::spin_loop();
    }
    let seen = cpu::now_in_order();
    wakeup.answer.store(seen.saturating_sub(began), Relaxed);
}

/// The CPU works for another task, which wakes the one that sleeps at some moment of its turn and goes on. How late after
/// the end of that turn it runs. All on one CPU: with more, one that has less to do could take it.
fn busy<W: Sharing>(measured: &mut Measured, _: &Conditions) {
    const WAKEUPS: usize = BEFORE + FEW_TRIES;

    let side = Side::new();
    let [turn_ends, wakes_at] = [const { AtomicU64::new(0) }; 2];
    let [late, waited] = [const { [const { AtomicU64::new(0) }; WAKEUPS] }; 2];
    let turn = apic::from_us(TURN_US);
    let sent = block::<W>(
        measured,
        [1, 2],
        TURN_US,
        Ends::ByFirstTask,
        |during, task| {
            if task == 1 {
                for (number, (late, waited)) in (1..).zip(late.iter().zip(&waited)) {
                    side.sleeps.store(number, Release);
                    tasks::sleep::<W>();
                    let now = cpu::now_in_order();
                    side.runs.store(number, Release);
                    late.store(now.saturating_sub(turn_ends.load(Relaxed)), Relaxed);
                    waited.store(now.saturating_sub(wakes_at.load(Relaxed)), Relaxed);
                }
                return;
            }
            let mut chance = cpu::now();
            for number in 1..=WAKEUPS as u64 {
                while side.sleeps.load(Acquire) < number {
                    tasks::give_up::<W>();
                }
                let began = tasks::turn_began();
                // Not right at its end: then the wakeup itself would be later than that.
                chance = next_by_chance(chance);
                let time = began + turn * (25 + (chance >> 32) % 950) / 1000;
                while cpu::now() < time {
                    core::hint::spin_loop();
                }
                turn_ends.store(began + turn, Relaxed);
                wakes_at.store(cpu::now(), Relaxed);
                tasks::wake::<W>(1);
                while side.runs.load(Acquire) < number {
                    core::hint::spin_loop();
                }
            }
            during.ends();
        },
    );
    for late in &late[BEFORE..] {
        measured.series(0).add(late.load(Relaxed) as i64);
    }
    measured.wakeups = WAKEUPS as u64;
    measured.check(measured.moves == 0, "a task has moved");
    measured.check(measured.halts == 0, "a CPU has halted beside work");
    measured.check(sent == 0, "a CPU was called that was busy");
    // Each a turn at most, or the mean would be that of one time for which the CPU was away.
    let waited = waited[BEFORE..]
        .iter()
        .map(|one| one.load(Relaxed).min(turn));
    let waited: u64 = waited.sum();
    let mean = waited / FEW_TRIES as u64;
    measured.check_time(
        (turn * 3 / 10..turn * 7 / 10).contains(&mean),
        "the wakeups were not anywhere in the turn",
    );
}

const fn of(name: &'static str, other: Other, run: fn(&mut Measured, &Conditions)) -> Block {
    let tries = match other {
        Other::Halted(us) if us > 1000 => FEW_TRIES,
        _ => TRIES,
    };
    Block {
        name,
        rounds: ROUNDS,
        cpus: if matches!(other, Other::SameCpu) {
            1
        } else {
            2
        },
        busy: 0,
        series: match other {
            Other::SameCpu => &["ns", "waker_ns"],
            _ => &["ns", "waker_ns", "answer_ns", "apart_ns"],
        },
        earlier: None,
        messages: match other {
            Other::Halted(_) => 2 * (BEFORE + tries) as u64,
            _ => 0,
        },
        run,
    }
}

macro_rules! wakes {
    ($($way:ty, $again:ty, $name:literal;)+) => {
        [$([
            of(named::<$way>($name, concat!("WAKES way=", $name, " other=same")), Other::SameCpu, |measured, _| {
                wakes::<$way>(measured, Other::SameCpu, TRIES)
            }),
            of(named::<$way>($name, concat!("WAKES way=", $name, " other=same_again")), Other::SameCpu, |measured, _| {
                wakes::<$again>(measured, Other::SameCpu, TRIES)
            }),
            of(named::<$way>($name, concat!("WAKES way=", $name, " other=loops")), Other::Loops, |measured, _| {
                wakes::<Loops<$way>>(measured, Other::Loops, TRIES)
            }),
            of(named::<$way>($name, concat!("WAKES way=", $name, " other=halted_50")), Other::Halted(50), |measured, _| {
                wakes::<$way>(measured, Other::Halted(50), TRIES)
            }),
            of(named::<$way>($name, concat!("WAKES way=", $name, " other=halted_5000")), Other::Halted(5_000), |measured, _| {
                wakes::<$way>(measured, Other::Halted(5_000), FEW_TRIES)
            }),
            Block {
                name: named::<$way>($name, concat!("WAKES way=", $name, " other=busy")),
                rounds: ROUNDS,
                cpus: 1,
                busy: 0,
                series: &["late_ns"],
                earlier: None,
                messages: 0,
                run: busy::<$way>,
            },
        ]),+]
    };
}

const BLOCKS: [[Block; 6]; 2] = wakes! {
    OneQueue, OneQueueAgain, "one_queue";
    Taking, TakingAgain, "taking";
};

pub const WAKES: &[Block] = BLOCKS.as_flattened();
/// For half a switch.
pub static SAME: &[Block] = &[const { BLOCKS[0][0].again_with(ROUNDS) }];
/// Own queues, and each place that another CPU is needed for.
pub static FEWER: &[Block] = &[
    const { BLOCKS[1][2].again_with(ROUNDS) },
    const { BLOCKS[1][3].again_with(ROUNDS) },
    const { BLOCKS[1][4].again_with(ROUNDS) },
];
