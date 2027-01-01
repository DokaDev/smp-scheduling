// SPDX-License-Identifier: GPL-2.0-or-later
//! What is tried with the library.

use smp_scheduling::way::{
    Both, EVENS, EveningOut, Evens, Fixed, From, Halted, Held, LockHeld, Many, Noted, NotesTooLate,
    NothingWaitsForLeft, OneQueue, PassedOver, Queues, TAKES, Takes, Taking, WaitedFor,
    WaitedForInTwoSteps, Way, Which, Woken,
};

use crate::flows::Case;
use crate::machine::How::{AtOnce, Counted, LookThenNote, NoteThenLook};
use crate::machine::Step::{
    Get, Give, GiveUp, LoopUntil, Set, SetAndWakeAll, Sleep, StartAgain, Wait, Wake,
};
use crate::machine::{Machine, Steps};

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
#[allow(dead_code)]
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
const STUCK: &str = "nobody can go on";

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

/// The one that wakes keeps its CPU until the other one has run: no other CPU may stay halted.
const NO_CPU_TO_SPARE: [Steps; 2] = [&[Sleep, Set], &[Wake(0), LoopUntil(1)]];

/// The same with two that are woken.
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
        begun::<W, 3, 3>(
            "3 CPUs, one wakes the next",
            [&[Sleep], &[Sleep, Wake(0)], &[Wake(1), GiveUp]],
            2,
        )
        .long(),
        tasks::<W, 3, 2>("3 CPUs from the start", [&[Sleep], &[Wake(0)]]).long(),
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
        EVENS: Option<Evens> = Some(Evens { every: 1, from: 2 }),
        WOKEN: Woken = Woken::ToHalted,
    }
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
    shared::<W>().into_iter().map(only_x86).collect()
}

/// With evening out. More CPUs and tasks than these have more plain words than the search can hold.
///
/// On x86 only: a CPU that has halted looks at the queues of the others whenever its timer comes. By the
/// rules of the language it can find the old lengths each time, for ever.
fn evening_out<W: Way, const TASKS: usize>() -> Vec<Named> {
    let fits = |case: &Named| {
        case.name.starts_with("2 CPUs") && (TASKS > 2 || !case.name.starts_with("2 CPUs, 3"))
    };
    let cases = shared::<W>().into_iter().filter(fits);
    cases.map(Named::only_x86).collect()
}

/// A few with each form, for the orders in the source.
fn orders() -> Vec<Named> {
    const GIVE_UP: [Steps; 2] = [&[GiveUp], &[GiveUp]];
    const WAKES: [Steps; 2] = [&[Sleep, Get], &[Give, Wake(0)]];
    const AGAIN: [Steps; 2] = [&[], &[StartAgain(0)]];
    vec![
        tasks::<OneQueue, 2, 2>("one queue, give up", GIVE_UP),
        tasks::<OneQueue, 2, 2>("one queue, sleeps, wakes", WAKES),
        tasks::<OneQueue, 2, 2>("one queue, a number again", AGAIN),
        tasks::<PassedOver, 2, 2>("passed over, give up", GIVE_UP),
        tasks::<PassedOver, 2, 2>("passed over, a number again", AGAIN),
        tasks::<PassedOver, 2, 3>("passed over, three", [&[GiveUp], &[], &[GiveUp]]),
        tasks::<WaitedFor, 2, 2>("waited for, give up", GIVE_UP),
        begun::<Taking, 2, 2>("taking, no CPU to spare", NO_CPU_TO_SPARE, 0),
        tasks::<TakingHalf, 2, 3>("taking half, takes two", [&[LoopUntil(1)], &[Set], &[]]),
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

/// Each with more than 300,000 states.
const LARGE: [(&str, &str); 16] = [
    ("passed-over", "3 CPUs, no CPU to spare"),
    ("waited-for", "3 CPUs, no CPU to spare"),
    ("lock-held", "3 CPUs, no CPU to spare"),
    ("taking-one-word", "3 CPUs, begun, no CPU to spare"),
    ("taking-to-halted", "3 CPUs, begun, no CPU to spare"),
    ("taking-to-halted", "3 CPUs, no CPU to spare"),
    ("taking-half", "3 CPUs, begun, no CPU to spare"),
    ("taking-newest", "3 CPUs, begun, no CPU to spare"),
    ("taking-where-woken", "3 CPUs, begun, no CPU to spare"),
    ("evening-out-to-halted", "2 CPUs, 3 give up"),
    ("evening-out-to-halted", "2 CPUs, there and back"),
    ("evening-out-to-halted", "2 CPUs, there and back, spread"),
    ("both", "2 CPUs, 3 give up"),
    ("both", "2 CPUs, there and back"),
    ("both", "2 CPUs, there and back, spread"),
    ("waiters", "two wait, note, then look"),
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
    let mut half = shared_with_fences::<TakingHalf>();
    half.push(tasks::<TakingHalf, 2, 3>("2 CPUs, takes two", [&[], &[], &[]]).only_x86());
    vec![
        part("one-queue", one_queue),
        part("passed-over", shared::<PassedOver>()),
        part("waited-for", shared::<WaitedFor>()),
        part("lock-held", shared::<LockHeld>()),
        part("fixed", fixed),
        part("taking", shared_with_fences::<Taking>()),
        part("taking-half", half),
        part("taking-newest", shared_with_fences::<TakingNewest>()),
        part(
            "taking-half-of-newest",
            // Each of the two alone is tried every time.
            (shared_with_fences::<TakingHalfOfNewest>().into_iter())
                .map(Named::long)
                .collect(),
        ),
        part("taking-one-word", shared_with_fences::<TakingOneWord>()),
        part(
            "taking-where-woken",
            shared_with_fences::<TakingWhereWoken>(),
        ),
        part("taking-to-halted", shared_with_fences::<TakingToHalted>()),
        part("evening-out", evening_out::<EveningOut, 2>()),
        part(
            "evening-out-to-halted",
            evening_out::<EveningOutToHalted, 3>(),
        ),
        part("both", evening_out::<Both, 3>()),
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
                tasks::<OneQueue, 2, 2>(
                    "look, then note",
                    [&[Wait(LookThenNote)], &[SetAndWakeAll]],
                )
                .wrong(STUCK),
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
                tasks::<WaitedForInTwoSteps, 2, 3>(
                    "waits, in two steps",
                    [&[GiveUp], &[GiveUp], &[GiveUp]],
                )
                .wrong(STUCK),
                tasks::<NotesTooLate, 2, 2>("notes after the last look", NO_CPU_TO_SPARE)
                    .wrong(STUCK),
                tasks::<TakingNotesTooLate, 2, 2>(
                    "taking, notes after the last look",
                    NO_CPU_TO_SPARE,
                )
                .wrong(STUCK),
                spread::<Fixed, 2, 3>(
                    "fixed, a CPU to spare",
                    [&[Wake(2), LoopUntil(1)], &[], &[Sleep, Set]],
                )
                .wrong(STUCK),
                spread::<EveningOutBothLocked, 2, 2>(
                    "both locks held, take from each other",
                    [&[GiveUp], &[GiveUp]],
                )
                .only_x86()
                .wrong(STUCK),
            ],
        ),
    ]
}

/// None here.
pub fn narrow() -> Vec<Named> {
    Vec::new()
}
