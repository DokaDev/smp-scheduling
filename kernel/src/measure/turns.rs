// SPDX-License-Identifier: GPL-2.0-or-later
//! Blocks with tasks. All begin together. Mostly the timer of one CPU ends them, so a turn only reads a word and adds one
//! to another that its CPU alone writes.

use core::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};

use smp_scheduling::way::{LockHeld, OneQueue, PassedOver, Queues, Taking, WaitedFor, Way};

use super::{Block, Conditions, LIMIT_US, Measured, Value, work};
use crate::cpu::{self, MOST};
use crate::tasks::{self, Begin, NO_END, OneQueueAgain, Sharing};
use crate::{apic, wake};

const ROUNDS: u32 = 5;
const FOR_US: u64 = 10_000;
/// Then no CPU has nothing to do.
pub const TASKS_OF_A_CPU: usize = 2;

/// Of one CPU, or of one task. In a line of its own.
#[repr(align(128))]
pub struct Own(pub AtomicU64);

impl Own {
    pub const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    pub const fn each() -> [Self; MOST] {
        [const { Self::new() }; MOST]
    }

    /// By its own CPU or task.
    pub fn add(&self, more: u64) {
        self.0.store(self.0.load(Relaxed) + more, Relaxed);
    }
}

/// What ends a block.
#[derive(Clone, Copy)]
pub enum Ends {
    AfterUs(u64),
    /// Or earlier, when a task finds that so many messages were sent as may be. See `During::ends_by_messages`.
    AfterUsOrMessages(u64),
    /// It calls `During::ends`, on the CPU on which it has begun. No timer is set.
    ByFirstTask,
}

/// Nothing in here is written between the beginning and the end.
#[repr(align(128))]
pub struct During {
    cpus: usize,
    /// At the start, and with those that the first one starts.
    tasks: usize,
    in_all: usize,
    there: AtomicUsize,
    has_begun: AtomicBool,
    is_ending: AtomicBool,
    is_over: AtomicBool,
    by_messages: AtomicBool,
    /// The CPU on which the first task was at the beginning. Both times are by its clock.
    on: AtomicUsize,
    began: AtomicU64,
    ended: AtomicU64,
    /// Before it, and then in it.
    moves: AtomicU64,
    halts: AtomicU64,
    sent: AtomicU64,
    turns: AtomicU64,
}

/// What a block has had so far.
pub struct SoFar {
    pub moves: u64,
    pub halts: u64,
    pub sent: u64,
    pub turns: u64,
    pub took: u64,
}

impl During {
    const fn new([cpus, tasks, in_all]: [usize; 3]) -> Self {
        Self {
            cpus,
            tasks,
            in_all,
            there: AtomicUsize::new(0),
            has_begun: AtomicBool::new(false),
            is_ending: AtomicBool::new(false),
            is_over: AtomicBool::new(false),
            by_messages: AtomicBool::new(false),
            on: AtomicUsize::new(0),
            began: AtomicU64::new(0),
            ended: AtomicU64::new(0),
            moves: AtomicU64::new(0),
            halts: AtomicU64::new(0),
            sent: AtomicU64::new(0),
            turns: AtomicU64::new(0),
        }
    }

    /// Called by each task first. Comes back when all are there.
    fn begins<W: Sharing>(&self, task: usize, ends: Ends) {
        let waits = || {
            if self.tasks > self.cpus || matches!(W::Way::QUEUES, Queues::Each) {
                tasks::give_up::<W>();
            } else {
                // Each stays on a CPU of its own. In one queue a CPU that comes late would find the second one, which has
                // run on the first CPU, and take it after the beginning.
                core::hint::spin_loop();
            }
        };
        self.there.fetch_add(1, AcqRel);
        if task > 0 {
            while !self.has_begun.load(Acquire) {
                waits();
            }
            return;
        }
        while self.there.load(Acquire) < self.tasks {
            waits();
        }
        let began = self.begins_now();
        self.has_begun.store(true, Release);
        if let Ends::AfterUs(us) | Ends::AfterUsOrMessages(us) = ends {
            tasks::interrupt_at(began + apic::from_us(us));
        }
    }

    /// The first task may call this once more, if what it measures begins later.
    pub fn begins_now(&self) -> u64 {
        self.on.store(cpu::this().number(), Relaxed);
        for (word, now) in self.counted() {
            word.store(now, Relaxed);
        }
        let began = cpu::now();
        self.began.store(began, Relaxed);
        began
    }

    fn counted(&self) -> [(&AtomicU64, u64); 4] {
        [
            (&self.moves, tasks::moves_so_far(self.in_all)),
            (&self.turns, tasks::turns_so_far(self.in_all)),
            (&self.halts, tasks::halt_count()),
            (&self.sent, apic::sent_count()),
        ]
    }

    pub fn so_far(&self) -> SoFar {
        let [moves, turns, halts, sent] =
            self.counted().map(|(word, now)| now - word.load(Relaxed));
        let took = cpu::now().saturating_sub(self.began.load(Relaxed));
        SoFar {
            moves,
            halts,
            sent,
            turns,
            took,
        }
    }

    pub fn began(&self) -> u64 {
        self.began.load(Relaxed)
    }

    /// In the handler of the timer, or by the first task.
    pub fn ends(&self) {
        if !self.has_begun.load(Acquire)
            || self.on.load(Relaxed) != cpu::this().number()
            || self.is_over.load(Relaxed)
        {
            return;
        }
        self.ends_now();
    }

    pub fn sent_so_far(&self) -> u64 {
        apic::sent_count().saturating_sub(self.sent.load(Relaxed))
    }

    /// By any task that has found that. The end is by the clock of its CPU then.
    pub fn ends_by_messages(&self) {
        if self.ends_now() {
            self.by_messages.store(true, Relaxed);
        }
    }

    /// On any CPU. Only the first call counts, and says so.
    pub fn ends_now(&self) -> bool {
        if self.is_ending.swap(true, AcqRel) {
            return false;
        }
        for (word, now) in self.counted() {
            word.store(now - word.load(Relaxed), Relaxed);
        }
        self.ended.store(cpu::now(), Relaxed);
        // Not before: when a task has ended its CPU halts, and that is not in the block any more.
        self.is_over.store(true, Release);
        true
    }

    pub fn goes_on(&self) -> bool {
        !self.is_over.load(Relaxed)
    }
}

/// `task` is called when all are there, and comes back soon after the end. Says how many messages were sent between the
/// beginning and the end.
pub fn block<W: Sharing>(
    measured: &mut Measured,
    [cpus, tasks]: [usize; 2],
    turn_us: u64,
    ends: Ends,
    task: impl Fn(&During, usize) + Sync,
) -> u64 {
    let begin = Begin {
        cpus,
        tasks,
        on: &|task| task % cpus,
    };
    block_from::<W>(measured, &begin, tasks, turn_us, ends, task)
}

/// The name of a row, if `way` is the name of this way.
pub const fn named<W: Sharing>(way: &str, row: &'static str) -> &'static str {
    let [way, own] = [way.as_bytes(), W::NAME.as_bytes()];
    assert!(
        way.len() == own.len(),
        "the row has the name of another way"
    );
    let mut place = 0;
    while place < way.len() {
        assert!(
            way[place] == own[place],
            "the row has the name of another way"
        );
        place += 1;
    }
    row
}

/// The same. Each task begins on the CPU that `begin` says, and there are `in_all` of them when the first one has started
/// the others.
pub fn block_from<W: Sharing>(
    measured: &mut Measured,
    begin: &Begin,
    in_all: usize,
    turn_us: u64,
    ends: Ends,
    task: impl Fn(&During, usize) + Sync,
) -> u64 {
    const { assert!(!W::IS_WATCHED, "what watches a way costs time") };
    let during = During::new([begin.cpus, begin.tasks, in_all]);
    let sent = apic::sent_count();
    let all = || {
        begin.run::<W>("block", LIMIT_US, turn_us, &|number| {
            during.begins::<W>(number, ends);
            task(&during, number);
        })
    };
    let ran = match ends {
        Ends::ByFirstTask => all(),
        _ => tasks::interrupted(LIMIT_US, &|| during.ends(), all),
    };
    match ends {
        _ if during.by_messages.load(Relaxed) => measured.ended_by = "messages",
        Ends::ByFirstTask => (),
        _ => measured.ended_by = "time",
    }
    let [began, ended] = [&during.began, &during.ended].map(|time| time.load(Relaxed));
    measured.took = ended.saturating_sub(began);
    measured.began = began;
    measured.moves = during.moves.load(Relaxed);
    measured.halts = during.halts.load(Relaxed);
    measured.turns = during.turns.load(Relaxed);
    // The other CPUs are called at the beginning, and by the last task.
    let sent_in_it = during.sent.load(Relaxed);
    measured.sent_around = apic::sent_count() - sent - sent_in_it;
    measured.check(ran.ended == in_all, "not all tasks have ended");
    measured.check(tasks::lost_calls() == 0, "a call was lost");
    sent_in_it
}

fn gives_up<W: Sharing, const CPUS: usize>(measured: &mut Measured, _: &Conditions) {
    let turns = Own::each();
    block::<W>(
        measured,
        [CPUS, CPUS * TASKS_OF_A_CPU],
        NO_END,
        Ends::AfterUs(FOR_US),
        |during, _| {
            while during.goes_on() {
                tasks::give_up::<W>();
                // Its turn has no end, so it stays on this CPU until it gives up again.
                turns[cpu::this().number()].add(1);
            }
        },
    );
    check_way::<W>(measured, CPUS);
    print_turns(measured, &turns[..CPUS]);
}

/// Time times CPUs, divided by all turns, and the parts of the CPUs: 100 is an equal one.
pub fn print_turns(measured: &mut Measured, turns: &[Own]) {
    let cpus = turns.len() as u64;
    let turns = turns.iter().map(|own| own.0.load(Relaxed));
    let all: u64 = turns.clone().sum();
    measured.turns = all;
    let time = apic::to_ns(measured.took * 100) * cpus;
    measured.value("ns", Value::Hundredths(time / all.max(1)));
    let part =
        |turns: Option<u64>| Value::Hundredths(100 * 100 * cpus * turns.unwrap_or(0) / all.max(1));
    measured.value("cpu_least", part(turns.clone().min()));
    measured.value("cpu_most", part(turns.max()));
}

/// With `TASKS_OF_A_CPU` in each queue no CPU has nothing to do. So with own queues nobody takes a task from another
/// CPU. If it does not fit, the row has the name of another way.
pub fn check_way<W: Sharing>(measured: &mut Measured, cpus: usize) {
    measured.check(measured.halts == 0, "a CPU had nothing to do");
    if matches!(W::Way::QUEUES, Queues::Each) {
        measured.check(measured.moves == 0, "a task has moved to another queue");
    } else if cpus == MOST {
        measured.check(measured.moves > 0, "one queue, and no task has moved");
    }
}

/// From before one task gives up until after that in the next one on the same CPU. On the first CPU, and the others do
/// the same. Every fourth turn, so that the tries are spread over more of the block.
fn gives_up_single<W: Sharing, const CPUS: usize>(measured: &mut Measured, _: &Conditions) {
    const TRIES: usize = 200;
    const BEFORE: usize = 10;
    const EVERY: u64 = 4;

    let [gave_up_at, turns] = [Own::each(), Own::each()];
    let tries = [const { AtomicU64::new(0) }; BEFORE + TRIES];
    let count = AtomicUsize::new(0);
    block::<W>(
        measured,
        [CPUS, CPUS * TASKS_OF_A_CPU],
        NO_END,
        Ends::AfterUs(FOR_US),
        |during, _| {
            while during.goes_on() {
                let own = &gave_up_at[cpu::this().number()].0;
                own.store(cpu::now_in_order(), Relaxed);
                tasks::give_up::<W>();
                let now = cpu::now_in_order();
                let here = cpu::this().number();
                turns[here].add(1);
                // Only the first CPU looks at the count, otherwise the line with it would go to and fro.
                if here == 0 && turns[here].0.load(Relaxed).is_multiple_of(EVERY) {
                    let number = count.load(Relaxed);
                    if let Some(steps) = tries.get(number) {
                        let before = gave_up_at[here].0.load(Relaxed);
                        steps.store(now.saturating_sub(before), Relaxed);
                        count.store(number + 1, Relaxed);
                    }
                }
            }
        },
    );
    let count = count.into_inner();
    measured.check_time(count == tries.len(), "too few turns on the first CPU");
    check_way::<W>(measured, CPUS);
    measured.turns = turns.iter().map(|own| own.0.load(Relaxed)).sum();
    // Without those that were not made.
    for steps in tries.iter().take(count).skip(BEFORE) {
        measured.series(0).add(steps.load(Relaxed) as i64);
    }
}

/// One task works and gives up, and nobody else is there. So it goes on, stays where it is, and calls nobody.
fn alone<W: Sharing>(measured: &mut Measured, conditions: &Conditions) {
    /// Of `work`, in one turn.
    const ROUNDS: u64 = 10_000;

    let turns = AtomicU64::new(0);
    let sent = block::<W>(
        measured,
        [wake::there(), 1],
        NO_END,
        Ends::AfterUs(FOR_US),
        |during, _| {
            while during.goes_on() {
                work(ROUNDS);
                tasks::give_up::<W>();
                turns.store(turns.load(Relaxed) + 1, Relaxed);
            }
        },
    );
    measured.turns = turns.into_inner();
    let time = apic::to_ns(measured.took * 100);
    measured.value("ns", Value::Hundredths(time / measured.turns.max(1)));
    let expected = conditions.work * ROUNDS / 1000;
    measured.value("expected", Value::Steps(expected as i64));
    measured.check(measured.moves == 0, "a task that is alone has moved");
    measured.check(sent == 0, "a task that is alone has called a CPU");
}

/// The same words in front of the bar as in the example for tools/join.py.
macro_rules! gives_up {
    ($($way:ty: $name:literal)+) => {
        [$(
            gives_up!(one $way, "GIVES_UP", $name, 1, gives_up::<$way, 1>, &[]),
            gives_up!(one $way, "GIVES_UP", $name, 2, gives_up::<$way, 2>, &[]),
            gives_up!(one $way, "GIVES_UP", $name, 4, gives_up::<$way, 4>, &[]),
            gives_up!(one $way, "GIVES_UP", $name, 8, gives_up::<$way, 8>, &[]),
            gives_up!(one $way, "GIVES_UP_SINGLE", $name, 8, gives_up_single::<$way, 8>, &["ns"]),
        )+]
    };
    (one $way:ty, $kind:literal, $name:literal, $cpus:literal, $run:expr, $series:expr) => {
        Block {
            name: named::<$way>($name, concat!($kind, " way=", $name, " cpus=", $cpus)),
            rounds: ROUNDS,
            cpus: $cpus,
            busy: 0,
            series: $series,
            earlier: None,
            messages: 0,
            run: $run,
        }
    };
}

pub const GIVES_UP: [Block; 30] = gives_up! {
    OneQueue: "one_queue"
    OneQueueAgain: "one_queue_again"
    PassedOver: "passed_over"
    WaitedFor: "waited_for"
    LockHeld: "lock_held"
    Taking: "taking"
};

macro_rules! alone {
    ($($way:ty: $name:literal)+) => {
        [$(Block {
            name: named::<$way>($name, concat!("CONTROL what=alone way=", $name)),
            rounds: ROUNDS,
            cpus: 1,
            busy: 1,
            series: &[],
            earlier: None,
            messages: 0,
            run: alone::<$way>,
        }),+]
    };
}

pub const ALONE: [Block; 5] = alone! {
    OneQueue: "one_queue"
    PassedOver: "passed_over"
    WaitedFor: "waited_for"
    LockHeld: "lock_held"
    Taking: "taking"
};
