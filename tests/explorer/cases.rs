// SPDX-License-Identifier: GPL-2.0-or-later
//! What is tried with the library.

use smp_scheduling::way::{NotesTooLate, NothingWaitsForLeft, OneQueue, Way};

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
}

impl Named {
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

fn tasks<W: Way, const CPUS: usize, const TASKS: usize>(
    name: &'static str,
    steps: [Steps; TASKS],
) -> Named {
    Named {
        name,
        make: Box::new(move || Box::new(Machine::<W, CPUS, TASKS>::new(steps))),
        extent: Extent::All,
        wrong: [None; 2],
    }
}

fn begun<W: Way, const CPUS: usize, const TASKS: usize>(
    name: &'static str,
    steps: [Steps; TASKS],
) -> Named {
    Named {
        make: Box::new(move || Box::new(Machine::<W, CPUS, TASKS>::begun(steps, TASKS - 1))),
        ..tasks::<W, CPUS, TASKS>(name, steps)
    }
}

/// The one that wakes keeps its CPU until the other one has run: no other CPU may stay halted.
const NO_CPU_TO_SPARE: [Steps; 2] = [&[Sleep, Set], &[Wake(0), LoopUntil(1)]];

pub fn parts() -> Vec<Part> {
    vec![
        Part {
            name: "one-queue",
            source: "src/scheduler.rs",
            cases: vec![
                tasks::<OneQueue, 2, 2>("2 CPUs, 2 give up", [&[GiveUp], &[GiveUp]]),
                tasks::<OneQueue, 2, 3>("2 CPUs, 3 give up", [&[GiveUp], &[GiveUp], &[GiveUp]]),
                tasks::<OneQueue, 2, 2>("2 CPUs, sleeps, wakes", [&[Sleep, Get], &[Give, Wake(0)]]),
                tasks::<OneQueue, 2, 2>(
                    "2 CPUs, sleeps twice",
                    [&[Sleep, Sleep], &[Wake(0), Wake(0)]],
                ),
                tasks::<OneQueue, 2, 2>(
                    "2 CPUs, there and back",
                    [&[Wake(1), Sleep], &[Sleep, Wake(0)]],
                ),
                tasks::<OneQueue, 2, 2>("2 CPUs, no CPU to spare", NO_CPU_TO_SPARE),
                tasks::<OneQueue, 2, 3>(
                    "2 CPUs, 3, sleeps, wakes",
                    [&[Sleep, GiveUp], &[GiveUp, Wake(0)], &[GiveUp]],
                ),
                tasks::<OneQueue, 2, 2>("2 CPUs, a number again", [&[], &[StartAgain(0)]]),
                begun::<OneQueue, 3, 2>("3 CPUs, one wakes", [&[Sleep], &[Wake(0)]]),
                begun::<OneQueue, 3, 3>(
                    "3 CPUs, no CPU to spare",
                    [
                        &[Sleep, Set],
                        &[Sleep, Set],
                        &[Wake(0), Wake(1), LoopUntil(2)],
                    ],
                ),
                begun::<OneQueue, 3, 3>(
                    "3 CPUs, one wakes the next",
                    [&[Sleep], &[Sleep, Wake(0)], &[Wake(1), GiveUp]],
                )
                .long(),
                tasks::<OneQueue, 3, 2>("3 CPUs from the start", [&[Sleep], &[Wake(0)]]).long(),
            ],
        },
        Part {
            name: "waiters",
            source: "",
            cases: vec![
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
        },
        Part {
            name: "wrong",
            source: "",
            cases: vec![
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
                tasks::<NotesTooLate, 2, 2>("notes after the last look", NO_CPU_TO_SPARE)
                    .wrong(STUCK),
            ],
        },
    ]
}

/// None here.
pub fn narrow() -> Vec<Named> {
    Vec::new()
}
