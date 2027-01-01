// SPDX-License-Identifier: GPL-2.0-or-later
//! What is tried with the library.

use smp_scheduling::way::{
    Both, EVENS, EveningOut, Evens, Fixed, From, Halted, Held, LockHeld, Many, Noted, NotesTooLate,
    NothingWaitsForLeft, OneQueue, PassedOver, Queues, TAKES, Takes, Taking, WaitedFor,
    WaitedForInTwoSteps, Way, Which, Woken,
};

use crate::flows::Case;
use crate::machine::After::{Free, HandedOver, HandedOverAfterOne};
use crate::machine::How::{AtOnce, Counted, LookThenNote, NoteThenLook};
use crate::machine::Step::{
    Add, Claim, Get, Give, GiveBack, GiveNumberBack, GiveOne, GiveUp, LeaveList, LoopThenTake,
    LoopUntil, LoopUntilFree, Note, NoteUnlessGiven, Set, SetAndWakeAll, Sleep, SleepUntil,
    StartAfterTheEnd, StartAgain, Take, TakeOnce, TakeOne, Wait, WaitForTheEnd, Wake, WakeFirst,
};
use crate::machine::{After, Machine, Steps};

pub struct Named {
    pub name: &'static str,
    pub make: Box<dyn Fn() -> Box<dyn Case> + Send + Sync>,
    pub extent: Extent,
    /// If something has to go wrong: a part of the text that says what. On x86, by the language.
    pub wrong: [Option<&'static str>; 2],
    /// By the rules of the language there are too many orders, or orders without an end.
    only_x86: bool,
}

impl Named {
    /// Whether this case is not tried with this memory.
    pub fn leaves_out(&self, memory: &str) -> bool {
        self.only_x86 && memory != "x86"
    }

    fn only_x86(self) -> Self {
        Self {
            only_x86: true,
            ..self
        }
    }

    fn wrong(self, text: &'static str) -> Self {
        Self {
            wrong: [Some(text); 2],
            ..self
        }
    }

    fn long(self) -> Self {
        Self {
            extent: Extent::Long,
            ..self
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Extent {
    All,
    /// All orders of steps too, but that takes longer than seconds.
    Long,
    /// Too many for all: so many orders by chance.
    Chance(usize),
}

/// A part of the library with its cases.
pub struct Part {
    pub name: &'static str,
    /// Where the orders stand that are made weaker with these cases. Empty if other parts do that.
    pub source: &'static str,
    pub cases: Vec<Named>,
}

/// Two accesses to the registers of a task that nothing orders.
const TWO_ON_ONE_STACK: &str = "nothing orders that and another access";
const NOT_ITS_LOCK: &str = "gives back a lock that it does not have";
/// Nobody can go on, and the first CPU waits for the second one in the library.
const IN_A_CIRCLE: &str = "nobody can go on: CPU 0 waits at src/scheduler.rs";

/// Three loops of `machine`: a CPU has halted, runs a task that keeps it, or wants a lock.
const HALTED: &str = "while message.compare_exchange(1, 0";
const KEPT: &str = "while self.there.load(Relaxed) < count";
const WANTS_LOCK: &str = "while self.0.compare_exchange(0, 1";

/// Nobody can go on, and each of the two CPUs waits in this loop.
fn stuck(loops: [&str; 2]) -> &'static str {
    let at = loops.map(|text| {
        let mut lines = include_str!("machine.rs").lines();
        let line = lines.position(|line| line.contains(text));
        // It waits in the next line.
        line.expect("a loop of `machine`") + 2
    });
    let file = "tests/explorer/machine.rs";
    let text = format!(
        "nobody can go on: CPU 0 waits at {file}:{}, CPU 1 waits at {file}:{}",
        at[0], at[1]
    );
    text.leak()
}

fn named(name: &'static str, make: impl Fn() -> Box<dyn Case> + Send + Sync + 'static) -> Named {
    Named {
        name,
        make: Box::new(make),
        extent: Extent::All,
        wrong: [None; 2],
        only_x86: false,
    }
}

fn tasks<W: Way, const CPUS: usize, const TASKS: usize>(
    name: &'static str,
    steps: [Steps; TASKS],
) -> Named {
    named(name, move || {
        Box::new(Machine::<W, CPUS, TASKS>::new(steps))
    })
}

/// Each task begins on another CPU.
fn spread<W: Way, const CPUS: usize, const TASKS: usize>(
    name: &'static str,
    steps: [Steps; TASKS],
) -> Named {
    let on = |task| task % CPUS;
    named(name, move || {
        Box::new(Machine::<W, CPUS, TASKS>::started(steps, on))
    })
}

/// All but the last task sleep, CPU 0 runs that, and so many of the others have halted.
fn begun<W: Way, const CPUS: usize, const TASKS: usize>(
    name: &'static str,
    steps: [Steps; TASKS],
    halted: usize,
) -> Named {
    named(name, move || {
        Box::new(Machine::<W, CPUS, TASKS>::begun(steps, halted))
    })
}

/// The first task has this lock, the others sleep for it, and CPU 0 runs the last one.
fn waited_for<const TASKS: usize>(
    name: &'static str,
    steps: [Steps; TASKS],
    after: After,
) -> Named {
    named(name, move || {
        Box::new(Machine::<OneQueue, 2, TASKS>::waited_for(steps, after))
    })
}

/// The one that wakes keeps its CPU until the other one has run: no other CPU may stay halted.
const NO_CPU_TO_SPARE: [Steps; 2] = [&[Sleep, Set], &[Wake(0), LoopUntil(1)]];

/// One waits for what the other one gives behind a sleeping lock. It is woken twice, and nobody meant the
/// first time. So it asks three times at most.
const BEHIND_FREE: [Steps; 2] = [
    &[
        Take(Free),
        NoteUnlessGiven(Free),
        LeaveList,
        Take(Free),
        NoteUnlessGiven(Free),
        LeaveList,
        Take(Free),
        Get,
        GiveBack(Free),
    ],
    &[Wake(0), Take(Free), Give, GiveBack(Free), WakeFirst],
];
const BEHIND_AFTER_ONE: [Steps; 2] = [
    &[
        Take(HandedOverAfterOne),
        NoteUnlessGiven(HandedOverAfterOne),
        LeaveList,
        Take(HandedOverAfterOne),
        NoteUnlessGiven(HandedOverAfterOne),
        LeaveList,
        Take(HandedOverAfterOne),
        Get,
        GiveBack(HandedOverAfterOne),
    ],
    &[
        Wake(0),
        Take(HandedOverAfterOne),
        Give,
        GiveBack(HandedOverAfterOne),
        WakeFirst,
    ],
];

/// All keep their CPU until every one of them has run.
const EACH_KEEPS: [Steps; 3] = [
    &[Sleep, Set, LoopUntil(2)],
    &[Sleep, Set, LoopUntil(2)],
    &[Wake(0), Wake(1), LoopUntil(2)],
];
/// As `NO_CPU_TO_SPARE`, with two that are woken.
const NO_CPU_TO_SPARE_3: [Steps; 3] = [
    &[Sleep, Set],
    &[Sleep, Set],
    &[Wake(0), Wake(1), LoopUntil(2)],
];

/// What is right with every way.
fn every_way<W: Way>() -> Vec<Named> {
    vec![
        tasks::<W, 2, 2>("2 CPUs, 2 give up", [&[GiveUp], &[GiveUp]]),
        tasks::<W, 2, 3>("2 CPUs, 3 give up", [&[GiveUp], &[GiveUp], &[GiveUp]]),
        tasks::<W, 2, 2>("2 CPUs, sleeps, wakes", [&[Sleep, Get], &[Give, Wake(0)]]),
        tasks::<W, 2, 2>(
            "2 CPUs, there and back",
            [&[Wake(1), Sleep], &[Sleep, Wake(0)]],
        ),
        spread::<W, 2, 2>(
            "2 CPUs, there and back, spread",
            [&[Wake(1), Sleep], &[Sleep, Wake(0)]],
        ),
        tasks::<W, 2, 3>(
            "2 CPUs, 3, sleeps, wakes",
            [&[Sleep, GiveUp], &[GiveUp, Wake(0)], &[GiveUp]],
        )
        .long(),
        spread::<W, 2, 2>("2 CPUs, a number again", [&[], &[StartAgain(0)]]),
        spread::<W, 2, 2>("2 CPUs, 2 give up, spread", [&[GiveUp], &[GiveUp]]),
        begun::<W, 3, 2>("3 CPUs, one wakes", [&[Sleep], &[Wake(0)]], 2),
    ]
}

/// What is right if a CPU that has nothing to do gets what is ready, wherever that is.
fn shared<W: Way>() -> Vec<Named> {
    let mut cases = every_way::<W>();
    cases.extend([
        tasks::<W, 2, 2>("2 CPUs, no CPU to spare", NO_CPU_TO_SPARE),
        begun::<W, 2, 2>("2 CPUs, begun, no CPU to spare", NO_CPU_TO_SPARE, 0),
        begun::<W, 2, 2>(
            "2 CPUs, begun, give up",
            [&[Sleep, GiveUp], &[Wake(0), GiveUp]],
            0,
        ),
        begun::<W, 3, 2>("3 CPUs, begun, no CPU to spare", NO_CPU_TO_SPARE, 1),
        begun::<W, 3, 3>("3 CPUs, no CPU to spare", NO_CPU_TO_SPARE_3, 2),
        begun::<W, 3, 3>("3 CPUs, each keeps its CPU", EACH_KEEPS, 1),
        begun::<W, 3, 3>(ONE_WAKES_THE_NEXT, NEXT, 2).long(),
        tasks::<W, 3, 2>(FROM_THE_START, [&[Sleep], &[Wake(0)]]).long(),
    ]);
    cases
}

/// Ways that only these cases need.
macro_rules! ways {
    ($($name:ident { $($constant:ident: $type:ty = $value:expr,)* })*) => {
        $(
            struct $name;

            impl Way for $name {
                const QUEUES: Queues = Queues::Each;
                $(const $constant: $type = $value;)*
            }
        )*
    };
}

ways! {
    TakingHalf {
        TAKES: Option<Takes> = Some(Takes { many: Many::Half, ..TAKES }),
    }
    TakingNewest {
        TAKES: Option<Takes> = Some(Takes { which: Which::Newest, from: From::Next, ..TAKES }),
    }
    TakingHalfOfNewest {
        TAKES: Option<Takes> = Some(Takes { many: Many::Half, which: Which::Newest, from: From::Next }),
    }
    TakingOneWord {
        TAKES: Option<Takes> = Some(TAKES),
        HALTED: Halted = Halted::OneWord,
    }
    TakingWhereWoken {
        TAKES: Option<Takes> = Some(TAKES),
        WOKEN: Woken = Woken::WhereItIsWoken,
    }
    TakingToHalted {
        TAKES: Option<Takes> = Some(TAKES),
        WOKEN: Woken = Woken::ToHalted,
    }
    TakingNotesTooLate {
        TAKES: Option<Takes> = Some(TAKES),
        NOTED: Noted = Noted::AfterLastLook,
    }
    EveningOutBothLocked {
        EVENS: Option<Evens> = Some(EVENS),
        HELD: Held = Held::OwnFirst,
    }
    EveningOutToHalted {
        EVENS: Option<Evens> = Some(Evens { every: 1, from: 2, ..EVENS }),
        WOKEN: Woken = Woken::ToHalted,
    }
}

const FROM_THE_START: &str = "3 CPUs from the start";
const ONE_WAKES_THE_NEXT: &str = "3 CPUs, one wakes the next";
const NEXT: [Steps; 3] = [&[Sleep], &[Sleep, Wake(0)], &[Wake(1), GiveUp]];
const NEXT_AND_ENDS: [Steps; 3] = [&[Sleep], &[Sleep, Wake(0)], &[Wake(1)]];

/// For the cases with too many orders for 2 GiB, or with orders that have no end.
const BY_CHANCE: Extent = Extent::Chance(4_000);

fn next_by_chance<W: Way>() -> Named {
    Named {
        extent: BY_CHANCE,
        ..begun::<W, 3, 3>("3 CPUs, one wakes the next, by chance", NEXT, 2)
    }
}

/// Smaller ones for a search of all orders. In both a CPU takes a task from the queue of another one while
/// that task is still being woken. Who wakes it, who takes it and whose queue it is are never three CPUs in
/// the first one. In the second one they can be, unless a task goes into the queue of the CPU that wakes it:
/// there one CPU has not halted yet. Whether that comes up in the large one is not known, the search for it
/// needs more than 2 GiB too.
fn next_smaller<W: Way>() -> [Named; 2] {
    [
        begun::<W, 3, 3>("3 CPUs, one wakes the next, one ends", NEXT_AND_ENDS, 2).long(),
        begun::<W, 3, 3>("3 CPUs, one wakes the next, one looks", NEXT_AND_ENDS, 1)
            .only_x86()
            .long(),
    ]
}

/// The same with a fence on each side. The search by the rules of the language keeps every fence, so only
/// those with few of them run there.
fn shared_with_fences<W: Way>() -> Vec<Named> {
    const FEW: [&str; 3] = [
        "2 CPUs, begun, no CPU to spare",
        "3 CPUs, begun, no CPU to spare",
        "3 CPUs, one wakes",
    ];
    let only_x86 = |case: Named| match FEW.contains(&case.name) {
        true => case,
        false => case.only_x86(),
    };
    let mut cases = shared::<W>();
    cases.retain(|case| case.name != FROM_THE_START);
    cases.into_iter().map(only_x86).collect()
}

/// With evening out. Of the cases with 3 CPUs only those in `three`: the others have more than 14 million
/// states and do not end within 2 GiB, or have more plain words than the search can hold.
///
/// All orders on x86 only: a CPU that has halted looks at the queues of the others whenever its timer comes.
/// By the rules of the language it can find the old lengths each time, for ever. The search holds only so
/// many fences and writes, and every halt adds some. By chance that is enough, but not with
/// `EveningOutToHalted`.
fn evening_out<W: Way>(three: &[&str]) -> Vec<Named> {
    let fits = |case: &Named| case.name.starts_with("2 CPUs") || three.contains(&case.name);
    let still = named("2 CPUs, no CPU to spare, time stands still", || {
        let steps: [Steps; 2] = [&[Wake(1), LoopUntil(1)], &[Sleep, Set]];
        Box::new(Machine::<W, 2, 2>::started(steps, |task| task).still())
    });
    let cases = shared::<W>().into_iter().filter(fits).chain([still]);
    cases.map(Named::only_x86).collect()
}

/// A CPU has to get the task from the one that woke it.
fn evening_out_by_chance<W: Way>() -> Named {
    Named {
        extent: BY_CHANCE,
        ..begun::<W, 3, 2>(
            "3 CPUs, begun, no CPU to spare, by chance",
            NO_CPU_TO_SPARE,
            1,
        )
    }
}

/// A few with each form, for the orders in the source. Two are not among them, those of `timed`: as long
/// as nobody else wakes a task that sleeps until a time, the wakeup orders the same, and otherwise the
/// search ends at the assertion.
fn orders() -> Vec<Named> {
    const GIVE_UP: [Steps; 2] = [&[GiveUp], &[GiveUp]];
    const WAKES: [Steps; 2] = [&[Sleep, Get], &[Give, Wake(0)]];
    const AGAIN: [Steps; 2] = [&[], &[StartAgain(0)]];
    vec![
        tasks::<OneQueue, 2, 2>("one queue, give up", GIVE_UP),
        tasks::<OneQueue, 2, 2>("one queue, sleeps, wakes", WAKES),
        tasks::<OneQueue, 2, 2>("one queue, a number again", AGAIN),
        tasks::<OneQueue, 2, 2>(
            "one queue, waits for the end",
            [&[Wake(1)], &[StartAfterTheEnd(0)]],
        ),
        tasks::<OneQueue, 2, 3>(
            "one queue, waits for the end, gives the number back",
            [&[], &[WaitForTheEnd(0)], &[StartAgain(0)]],
        ),
        tasks::<OneQueue, 2, 3>(
            "one queue, a number that is not used",
            [
                &[],
                &[WaitForTheEnd(0)],
                &[Claim(0), GiveUp, GiveNumberBack(0)],
            ],
        ),
        tasks::<PassedOver, 2, 2>("passed over, give up", GIVE_UP),
        tasks::<PassedOver, 2, 2>("passed over, a number again", AGAIN),
        tasks::<PassedOver, 2, 3>("passed over, three", [&[GiveUp], &[], &[GiveUp]]),
        tasks::<WaitedFor, 2, 2>("waited for, give up", GIVE_UP),
        begun::<Taking, 2, 2>("taking, no CPU to spare", NO_CPU_TO_SPARE, 0),
        tasks::<TakingHalf, 2, 3>("taking half, takes two", [&[LoopUntil(1)], &[Set], &[]]),
        // The same by a CPU whose task has just ended.
        named("taking half, ends, takes two", || {
            let steps: [Steps; 4] = [&[], &[LoopUntil(1)], &[Set], &[]];
            let on = |task| usize::from(task == 0);
            Box::new(Machine::<TakingHalf, 2, 4>::started(steps, on))
        }),
        begun::<TakingOneWord, 2, 2>("taking, one word, no CPU to spare", NO_CPU_TO_SPARE, 0),
        begun::<TakingToHalted, 2, 2>("taking, to halted, no CPU to spare", NO_CPU_TO_SPARE, 0),
    ]
}

fn part(name: &'static str, cases: Vec<Named>) -> Part {
    let sorted = |case: Named| match LARGE.contains(&(name, case.name)) {
        true => case.long(),
        false => case,
    };
    Part {
        name,
        source: "",
        cases: cases.into_iter().map(sorted).collect(),
    }
}

/// Like `OneQueue`, and others see which tasks run.
struct ShowsRunning;

impl Way for ShowsRunning {
    const QUEUES: Queues = Queues::One;
    const SHOWS_RUNNING: bool = true;
}

/// What tasks wait with.
fn sleeping() -> Vec<Named> {
    const FREE: Steps = &[Take(Free), Add, GiveBack(Free)];
    const FREE_TWICE: Steps = &[
        Take(Free),
        Add,
        GiveBack(Free),
        Take(Free),
        Add,
        GiveBack(Free),
    ];
    const HANDED: Steps = &[Take(HandedOver), Add, GiveBack(HandedOver)];
    const HANDED_TWICE: Steps = &[
        Take(HandedOver),
        Add,
        GiveBack(HandedOver),
        Take(HandedOver),
        Add,
        GiveBack(HandedOver),
    ];
    const AFTER_ONE: Steps = &[Take(HandedOverAfterOne), Add, GiveBack(HandedOverAfterOne)];
    const AFTER_ONE_TWICE: Steps = &[
        Take(HandedOverAfterOne),
        Add,
        GiveBack(HandedOverAfterOne),
        Take(HandedOverAfterOne),
        Add,
        GiveBack(HandedOverAfterOne),
    ];
    const AFTER_ONE_3_TIMES: Steps = &[
        Take(HandedOverAfterOne),
        Add,
        GiveBack(HandedOverAfterOne),
        Take(HandedOverAfterOne),
        Add,
        GiveBack(HandedOverAfterOne),
        Take(HandedOverAfterOne),
        Add,
        GiveBack(HandedOverAfterOne),
    ];
    const LOOPS: Steps = &[LoopThenTake, Add, GiveBack(Free)];
    const FREE_AHEAD: Steps = &[
        LoopUntilFree(Free),
        Add,
        GiveBack(Free),
        LoopUntilFree(Free),
        Add,
        GiveBack(Free),
    ];
    const HANDED_AHEAD: Steps = &[
        LoopUntilFree(HandedOver),
        Add,
        GiveBack(HandedOver),
        LoopUntilFree(HandedOver),
        Add,
        GiveBack(HandedOver),
    ];
    const AFTER_ONE_AHEAD: Steps = &[
        LoopUntilFree(HandedOverAfterOne),
        Add,
        GiveBack(HandedOverAfterOne),
        LoopUntilFree(HandedOverAfterOne),
        Add,
        GiveBack(HandedOverAfterOne),
    ];
    let watched = |name, steps, ends| {
        named(name, move || {
            Box::new(Machine::<OneQueue, 2, 2>::watched(steps, ends))
        })
    };
    vec![
        tasks::<OneQueue, 2, 2>("free, 2 tasks", [FREE; 2]),
        tasks::<OneQueue, 2, 3>("free, 3 tasks", [FREE; 3]),
        // One gives it back, and before it takes away the note that others wait, another one has it.
        tasks::<OneQueue, 2, 2>("free, both take it twice", [FREE_TWICE; 2]),
        tasks::<OneQueue, 2, 2>(
            "free, gives up with it",
            [&[Take(Free), GiveUp, Add, GiveBack(Free)], FREE],
        ),
        tasks::<OneQueue, 2, 2>("handed over, 2 tasks", [HANDED; 2]),
        tasks::<OneQueue, 2, 3>("handed over, 3 tasks", [HANDED; 3]),
        tasks::<OneQueue, 2, 2>("handed over, one takes it twice", [HANDED_TWICE, HANDED]),
        tasks::<OneQueue, 2, 2>(
            "handed over, gives up with it",
            [
                &[Take(HandedOver), GiveUp, Add, GiveBack(HandedOver)],
                HANDED,
            ],
        ),
        tasks::<OneQueue, 2, 2>("handed over after one, 2 tasks", [AFTER_ONE; 2]),
        tasks::<OneQueue, 2, 3>("handed over after one, 3 tasks", [AFTER_ONE; 3]),
        tasks::<OneQueue, 2, 3>(
            "handed over after one, two woken in vain",
            [AFTER_ONE_3_TIMES, AFTER_ONE, AFTER_ONE],
        )
        .only_x86(),
        tasks::<OneQueue, 2, 2>(
            "handed over after one, one takes it twice",
            [AFTER_ONE_TWICE, AFTER_ONE],
        ),
        tasks::<OneQueue, 2, 2>(
            "handed over after one, gives up with it",
            [
                &[
                    Take(HandedOverAfterOne),
                    GiveUp,
                    Add,
                    GiveBack(HandedOverAfterOne),
                ],
                AFTER_ONE,
            ],
        ),
        tasks::<OneQueue, 2, 2>(
            "handed over after one, one wakeup too many",
            [
                AFTER_ONE,
                &[
                    Take(HandedOverAfterOne),
                    Add,
                    Wake(0),
                    GiveBack(HandedOverAfterOne),
                ],
            ],
        ),
        // One has it, one sleeps for it, and one that does not wait takes it twice as soon as it is free.
        waited_for(
            "free, one goes before who waits",
            [FREE, FREE, FREE_AHEAD],
            Free,
        ),
        waited_for(
            "handed over, one asks without waiting",
            [HANDED, HANDED, HANDED_AHEAD],
            HandedOver,
        ),
        waited_for(
            "handed over after one, one goes before who waits",
            [AFTER_ONE, AFTER_ONE, AFTER_ONE_AHEAD],
            HandedOverAfterOne,
        ),
        // With one that sleeps the note would not be needed here: it was woken, and makes it again itself.
        waited_for(
            "handed over after one, two wait, one goes before them",
            [
                AFTER_ONE,
                AFTER_ONE,
                AFTER_ONE,
                &[
                    LoopUntilFree(HandedOverAfterOne),
                    Add,
                    GiveBack(HandedOverAfterOne),
                ],
            ],
            HandedOverAfterOne,
        ),
        waited_for(
            "handed over after one, two wait, one goes before them twice",
            [AFTER_ONE, AFTER_ONE, AFTER_ONE, AFTER_ONE_AHEAD],
            HandedOverAfterOne,
        ),
        waited_for(
            "free, two wait, one goes before them twice",
            [FREE, FREE, FREE, FREE_AHEAD],
            Free,
        ),
        tasks::<ShowsRunning, 2, 2>("loops, 2 tasks", [LOOPS; 2]),
        tasks::<ShowsRunning, 2, 2>(
            "loops, gives up with it",
            [&[LoopThenTake, GiveUp, Add, GiveBack(Free)], LOOPS],
        ),
        // A wakeup that has nothing to do with the lock.
        tasks::<OneQueue, 2, 2>(
            "free, one wakeup too many",
            [FREE, &[Take(Free), Add, Wake(0), GiveBack(Free)]],
        ),
        tasks::<OneQueue, 2, 2>(
            "handed over, one wakeup too many",
            [
                HANDED,
                &[Take(HandedOver), Add, Wake(0), GiveBack(HandedOver)],
            ],
        ),
        tasks::<OneQueue, 2, 2>("count", [&[TakeOne, Get], &[Give, GiveOne]]),
        tasks::<OneQueue, 2, 3>(
            "count, two take",
            [&[TakeOne], &[TakeOne], &[GiveOne, GiveOne]],
        ),
        tasks::<OneQueue, 2, 2>("waits for the end", [&[GiveUp], &[StartAfterTheEnd(0)]]),
        watched(
            "all end, nobody notices anything",
            [&[Sleep], &[Wake(0)]],
            true,
        ),
        watched(
            "two wait for each other",
            [&[StartAfterTheEnd(1)], &[StartAfterTheEnd(0)]],
            false,
        ),
        tasks::<OneQueue, 2, 2>("until a time", [&[SleepUntil(2)], &[SleepUntil(1)]]),
        tasks::<OneQueue, 2, 2>(
            "until a time, twice",
            [&[SleepUntil(1), SleepUntil(2)], &[GiveUp]],
        ),
        watched(
            "until a time, nobody notices anything",
            [&[SleepUntil(1), Wake(1)], &[Sleep]],
            true,
        ),
        watched("one waits for good", [&[Sleep], &[GiveUp]], false),
    ]
}

/// Each with more than 300,000 states.
const LARGE: [(&str, &str); 35] = [
    ("one-queue", "3 CPUs, each keeps its CPU"),
    ("passed-over", "3 CPUs, each keeps its CPU"),
    ("waited-for", "3 CPUs, each keeps its CPU"),
    ("lock-held", "3 CPUs, each keeps its CPU"),
    ("passed-over", "3 CPUs, no CPU to spare"),
    ("waited-for", "3 CPUs, no CPU to spare"),
    ("lock-held", "3 CPUs, no CPU to spare"),
    ("taking-one-word", "3 CPUs, begun, no CPU to spare"),
    ("taking-to-halted", "3 CPUs, begun, no CPU to spare"),
    ("taking-to-halted", "3 CPUs, no CPU to spare"),
    ("taking-half", "3 CPUs, begun, no CPU to spare"),
    ("taking-newest", "3 CPUs, begun, no CPU to spare"),
    ("taking-where-woken", "3 CPUs, begun, no CPU to spare"),
    ("evening-out", "2 CPUs, 3 give up"),
    ("evening-out", "3 CPUs, one wakes"),
    ("evening-out", "3 CPUs, begun, no CPU to spare"),
    ("evening-out-to-halted", "2 CPUs, 3 give up"),
    ("evening-out-to-halted", "2 CPUs, there and back"),
    ("evening-out-to-halted", "2 CPUs, there and back, spread"),
    ("evening-out-to-halted", "3 CPUs, one wakes"),
    ("evening-out-to-halted", "3 CPUs, begun, no CPU to spare"),
    ("both", "2 CPUs, 3 give up"),
    ("both", "2 CPUs, there and back"),
    ("both", "2 CPUs, there and back, spread"),
    ("both", "3 CPUs, no CPU to spare"),
    ("both", "3 CPUs, each keeps its CPU"),
    ("waiters", "behind a lock"),
    ("waiters", "behind a lock, handed over after one"),
    ("waiters", "two wait, note, then look"),
    ("sleeping", "free, 3 tasks"),
    ("sleeping", "handed over, 3 tasks"),
    ("sleeping", "handed over after one, 3 tasks"),
    ("sleeping", "handed over after one, two woken in vain"),
    ("sleeping", "free, two wait, one goes before them twice"),
    (
        "sleeping",
        "handed over after one, two wait, one goes before them twice",
    ),
];

pub fn parts() -> Vec<Part> {
    let mut one_queue = shared::<OneQueue>();
    one_queue.push(tasks::<OneQueue, 2, 2>(
        "2 CPUs, sleeps twice",
        [&[Sleep, Sleep], &[Wake(0), Wake(0)]],
    ));
    let mut fixed = every_way::<Fixed>();
    fixed.push(spread::<Fixed, 2, 2>(
        "2 CPUs, no CPU to spare, spread",
        NO_CPU_TO_SPARE,
    ));
    let too_large = |case: &Named| case.name != ONE_WAKES_THE_NEXT;
    let mut half = shared_with_fences::<TakingHalf>();
    half.retain(too_large);
    half.extend(next_smaller::<TakingHalf>());
    half.push(tasks::<TakingHalf, 2, 3>("2 CPUs, takes two", [&[], &[], &[]]).only_x86());
    let mut taking = shared_with_fences::<Taking>();
    taking.retain(too_large);
    taking.push(next_by_chance::<Taking>());
    taking.extend(next_smaller::<Taking>());
    taking.push(Named {
        extent: BY_CHANCE,
        ..tasks::<Taking, 3, 2>("3 CPUs from the start, by chance", [&[Sleep], &[Wake(0)]])
    });
    let mut one_word = shared_with_fences::<TakingOneWord>();
    one_word.retain(too_large);
    one_word.push(next_by_chance::<TakingOneWord>());
    one_word.extend(next_smaller::<TakingOneWord>().map(Named::only_x86));
    let mut where_woken = shared_with_fences::<TakingWhereWoken>();
    where_woken.retain(too_large);
    where_woken.extend(next_smaller::<TakingWhereWoken>());
    let mut evening =
        evening_out::<EveningOut>(&["3 CPUs, one wakes", "3 CPUs, begun, no CPU to spare"]);
    evening.push(evening_out_by_chance::<EveningOut>());
    let mut both = evening_out::<Both>(&[
        "3 CPUs, one wakes",
        "3 CPUs, begun, no CPU to spare",
        "3 CPUs, no CPU to spare",
        "3 CPUs, each keeps its CPU",
    ]);
    both.push(evening_out_by_chance::<Both>());
    vec![
        part("one-queue", one_queue),
        part("passed-over", shared::<PassedOver>()),
        part("waited-for", shared::<WaitedFor>()),
        part("lock-held", shared::<LockHeld>()),
        part("fixed", fixed),
        part("taking", taking),
        part("taking-half", half),
        part("taking-newest", shared_with_fences::<TakingNewest>()),
        part(
            "taking-half-of-newest",
            // Each of the two alone is tried every time.
            (shared_with_fences::<TakingHalfOfNewest>().into_iter())
                .map(Named::long)
                .collect(),
        ),
        part("taking-one-word", one_word),
        part("taking-where-woken", where_woken),
        part("taking-to-halted", shared_with_fences::<TakingToHalted>()),
        part("evening-out", evening),
        part(
            "evening-out-to-halted",
            evening_out::<EveningOutToHalted>(&[
                "3 CPUs, one wakes",
                "3 CPUs, begun, no CPU to spare",
            ]),
        ),
        part("both", both),
        Part {
            source: "src/sleeping.rs",
            ..part("sleeping", sleeping())
        },
        Part {
            name: "orders",
            source: "src/scheduler.rs",
            cases: orders(),
        },
        part(
            "waiters",
            vec![
                tasks::<OneQueue, 2, 2>("counted", [&[Wait(Counted)], &[Set, Wake(0)]]),
                tasks::<OneQueue, 2, 2>(
                    "note, then look",
                    [&[Wait(NoteThenLook)], &[SetAndWakeAll]],
                ),
                tasks::<OneQueue, 2, 2>("at once", [&[Wait(AtOnce)], &[SetAndWakeAll]]),
                tasks::<OneQueue, 2, 2>("behind a lock", BEHIND_FREE),
                tasks::<OneQueue, 2, 2>("behind a lock, handed over after one", BEHIND_AFTER_ONE),
                tasks::<OneQueue, 2, 3>(
                    "two wait, note, then look",
                    [
                        &[Wait(NoteThenLook)],
                        &[Wait(NoteThenLook)],
                        &[SetAndWakeAll],
                    ],
                ),
            ],
        ),
        part(
            "wrong",
            vec![
                // Task 0 is in the list, and nobody looks there any more.
                tasks::<OneQueue, 2, 2>(
                    "look, then note",
                    [&[Wait(LookThenNote)], &[SetAndWakeAll]],
                )
                .wrong(stuck([HALTED, HALTED])),
                tasks::<NothingWaitsForLeft, 2, 2>(
                    "give up, left not looked at",
                    [&[GiveUp], &[GiveUp]],
                )
                .wrong(TWO_ON_ONE_STACK),
                tasks::<NothingWaitsForLeft, 2, 2>(
                    "woken, left not looked at",
                    [&[Sleep], &[Wake(0)]],
                )
                .wrong(TWO_ON_ONE_STACK),
                tasks::<NothingWaitsForLeft, 2, 2>(
                    "a number again, left not looked at",
                    [&[], &[StartAgain(0)]],
                )
                .wrong(TWO_ON_ONE_STACK),
                tasks::<WaitedForInTwoSteps, 2, 2>("waits, in two steps", [&[GiveUp], &[GiveUp]])
                    .wrong(IN_A_CIRCLE),
                tasks::<OneQueue, 2, 2>(
                    "until a time, woken by somebody else, until a time",
                    [&[SleepUntil(1), SleepUntil(2)], &[Wake(0)]],
                )
                .wrong("is still in a list of times"),
                tasks::<OneQueue, 2, 2>(
                    "until a time, woken by somebody else, ends",
                    [&[SleepUntil(1)], &[Wake(0)]],
                )
                .wrong("is still in a list of times"),
                tasks::<OneQueue, 2, 2>(
                    "free, one gives it back that does not have it",
                    [&[Take(Free), GiveUp, GiveBack(Free)], &[GiveBack(Free)]],
                )
                .wrong(NOT_ITS_LOCK),
                tasks::<OneQueue, 2, 2>(
                    "handed over, one gives it back that does not have it",
                    [
                        &[Take(HandedOver), GiveUp, GiveBack(HandedOver)],
                        &[GiveBack(HandedOver)],
                    ],
                )
                .wrong(NOT_ITS_LOCK),
                tasks::<OneQueue, 2, 2>("ends in a list", [&[Note], &[]])
                    .wrong("is still in a list of those who wait"),
                // The first one has to keep it until the second one has asked.
                tasks::<OneQueue, 2, 2>(
                    "woken by a lock, ends",
                    [
                        &[
                            Take(HandedOverAfterOne),
                            LoopUntil(1),
                            GiveBack(HandedOverAfterOne),
                        ],
                        &[Set, TakeOnce(HandedOverAfterOne)],
                    ],
                )
                .wrong("has not asked again for the lock"),
                tasks::<OneQueue, 2, 2>(
                    "takes a lock while it is in a list",
                    [&[Note, Take(HandedOverAfterOne)], &[]],
                )
                .wrong("takes a lock while it waits in another list"),
                // In this one and the next two a task is ready, and the CPU that could run it has halted.
                // The other CPU runs a task that waits until that one has run.
                tasks::<NotesTooLate, 2, 2>("notes after the last look", NO_CPU_TO_SPARE)
                    .wrong(stuck([HALTED, KEPT])),
                tasks::<TakingNotesTooLate, 2, 2>(
                    "taking, notes after the last look",
                    NO_CPU_TO_SPARE,
                )
                .wrong(stuck([KEPT, HALTED])),
                spread::<Fixed, 2, 3>(
                    "fixed, a CPU to spare",
                    [&[Wake(2), LoopUntil(1)], &[], &[Sleep, Set]],
                )
                .wrong(stuck([KEPT, HALTED])),
                spread::<EveningOutBothLocked, 2, 2>(
                    "both locks held, take from each other",
                    [&[GiveUp], &[GiveUp]],
                )
                .only_x86()
                .wrong(stuck([WANTS_LOCK, WANTS_LOCK])),
            ],
        ),
    ]
}

/// None here.
pub fn narrow() -> Vec<Named> {
    Vec::new()
}
