// SPDX-License-Identifier: GPL-2.0-or-later
//! A few CPUs that run tasks as a kernel would, without one.
//!
//! What a task does is a list of steps. Its registers are one plain word, the number of the next step:
//! written when a CPU leaves the task and read when one goes on with it. Two CPUs on one stack are two
//! accesses to this word that nothing orders. A CPU without work waits for a message, and if it gets
//! none the search finds that nobody can go on.

use std::mem;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};

use smp_locks::Lock;
use smp_locks::memory::{Memory, Plain, Word};
use smp_scheduling::waiters::Waiters;
use smp_scheduling::way::Way;
use smp_scheduling::{Calls, Here, Next, Scheduler, Why};

use crate::flows::{Alone, Case, Explored, Shared};

/// The locks were tried in all orders in smp-locks. This one is only for here: whoever comes too late
/// writes nothing, which leaves the fewest states.
pub struct L(Shared);

impl Lock<Explored> for L {
    const NEW: Self = Self(Shared::ZERO);
    type Place = ();
    const NEW_PLACE: () = ();

    unsafe fn lock(&self, (): &()) {
        while self.0.compare_exchange(0, 1, Acquire, Relaxed).is_err() {
            Explored::pause();
        }
    }

    unsafe fn unlock(&self, (): &()) {
        self.0.store(0, Release);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    GiveUp,
    /// Until a wakeup.
    Sleep,
    Wake(usize),
    /// Writes and reads something that only the wakeup hands on.
    Give,
    Get,
    /// Waits in a loop until this task has ended and its stack is free, and starts it once more.
    StartAgain(usize),
    /// What tasks wait for is there from now on. Without a wakeup, and with one for each in the list.
    Set,
    SetAndWakeAll,
    /// Keeps the CPU until so many have done `Set`.
    LoopUntil(usize),
    /// Four ways to wait for it. Afterwards it has to be there.
    Wait(How),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum How {
    /// Looks, sleeps, looks again. Somebody knows which task to wake.
    Counted,
    /// Notes in the list that it waits, looks again, sleeps.
    NoteThenLook,
    /// Both behind the lock of the list.
    AtOnce,
    /// Looks, notes that it waits, sleeps.
    LookThenNote,
}

pub type Steps = &'static [Step];

pub struct Machine<W: Way, const CPUS: usize, const TASKS: usize> {
    steps: [Steps; TASKS],
    scheduler: Scheduler<Explored, L, W, CPUS, TASKS>,
    waiters: Waiters<Explored, L, CPUS>,
    there: Shared,
    given: Alone,
    registers: [Alone; TASKS],
    messages: [Shared; CPUS],
    ended: Shared,
    /// The task that CPU 0 runs at the start.
    begins: Option<usize>,
    /// How many others have halted then.
    halted: usize,
}

impl<W: Way, const CPUS: usize, const TASKS: usize> Machine<W, CPUS, TASKS> {
    /// All begin on CPU 0, task 0 is the first in the queue.
    pub fn new(steps: [Steps; TASKS]) -> Self {
        Self::started(steps, |_| 0)
    }

    /// `on` says on which CPU a task begins.
    pub fn started(steps: [Steps; TASKS], on: fn(usize) -> usize) -> Self {
        let machine = Self {
            steps,
            scheduler: Scheduler::NEW,
            waiters: Waiters::NEW,
            there: Shared::ZERO,
            given: Alone::ZERO,
            registers: [const { Alone::ZERO }; TASKS],
            messages: [const { Shared::ZERO }; CPUS],
            ended: Shared::ZERO,
            begins: None,
            halted: 0,
        };
        // SAFETY: no CPU runs yet, and the lock keeps no address.
        let here = unsafe { machine.scheduler.here(0) };
        for task in 0..TASKS {
            assert!(here.claim(task));
            assert!(
                here.start(task, on(task)).is_empty(),
                "nobody has halted yet"
            );
        }
        machine
    }

    /// Begins later, so that there are fewer orders: the first `sleepers` tasks have done their first
    /// step, which is `Sleep`, CPU 0 is on the stack of the next task, which is the last one, and so many
    /// of the other CPUs have halted. The rest is about to.
    pub fn begun(steps: [Steps; TASKS], halted: usize) -> Self {
        let sleepers = TASKS - 1;
        let machine = Self {
            begins: Some(sleepers),
            halted,
            ..Self::new(steps)
        };
        // SAFETY: as above, and one after the other.
        let here = |cpu| unsafe { machine.scheduler.here(cpu) };
        let next = |why| {
            let mut next = here(0).next(why, 0);
            assert!(here(0).left().is_empty());
            if next == Next::Nothing {
                next = here(0).next(Why::Idle, 0);
                assert!(here(0).left().is_empty());
            }
            next
        };
        assert_eq!(next(Why::Idle), Next::Run(0));
        for task in 0..sleepers {
            assert_eq!(steps[task][0], Step::Sleep);
            // SAFETY: as above.
            unsafe { machine.registers[task].write(1) };
            assert_eq!(next(Why::Sleeps), Next::Run(task + 1));
        }
        for cpu in 1..=halted {
            assert!(here(cpu).about_to_halt());
        }
        machine
    }

    fn send(&self, calls: Calls) {
        for cpu in calls {
            self.call(cpu);
        }
    }

    /// An exchange and not a write: by the rules of the language a write could take its place before the
    /// one that has used up an earlier message, and would be lost. An interrupt is not.
    fn call(&self, cpu: usize) {
        self.messages[cpu].swap(1, Release);
    }

    fn halt(&self, here: &Here<'_, Explored, L, W, CPUS, TASKS>, me: usize) {
        // The timer comes at some time, which can be at once.
        if here.due().is_some() {
            return;
        }
        let message = &self.messages[me];
        while message.compare_exchange(1, 0, Acquire, Relaxed).is_err() {
            Explored::pause();
        }
    }

    /// How often a task ends.
    fn lives(&self) -> usize {
        let steps = self.steps.iter().copied().flatten();
        TASKS
            + steps
                .filter(|step| matches!(step, Step::StartAgain(_)))
                .count()
    }

    fn all_ended(&self) -> bool {
        self.ended.load(Acquire) == self.lives()
    }

    /// The CPU has just switched to this task, and comes back when it is on its own stack again.
    fn run(&self, here: &Here<'_, Explored, L, W, CPUS, TASKS>, mut task: usize) {
        loop {
            // SAFETY: that nobody else runs the task is what is tried.
            let mut at = unsafe { self.registers[task].read() };
            // At the start once more than needed: then nobody was left.
            self.send(here.left());
            let next = loop {
                let why = self.step(here, task, at);
                at += 1;
                match why.map(|why| here.next(why, 0)) {
                    None | Some(Next::Same) => {}
                    Some(next) => break next,
                }
            };
            // SAFETY: as above.
            unsafe { self.registers[task].write(at) };
            match next {
                Next::Run(other) => task = other,
                _ => break self.send(here.left()),
            }
        }
    }

    /// Returns why the task leaves the CPU, if it does.
    fn step(
        &self,
        here: &Here<'_, Explored, L, W, CPUS, TASKS>,
        task: usize,
        at: usize,
    ) -> Option<Why> {
        assert_eq!(here.running(), Some(task), "the task that runs");
        let Some(step) = self.steps[task].get(at) else {
            if self.ended.fetch_add(1, AcqRel) + 1 == self.lives() {
                for cpu in 0..CPUS {
                    self.call(cpu);
                }
            }
            return Some(Why::Ends);
        };
        match *step {
            Step::GiveUp => return Some(Why::GivesUp),
            Step::Sleep => return Some(Why::Sleeps),
            Step::Wake(other) => self.send(here.wake(other)),
            // SAFETY: that the two come one after the other is what is tried.
            Step::Give => unsafe { self.given.write(1) },
            // SAFETY: as above.
            Step::Get => assert_eq!(unsafe { self.given.read() }, 1, "what was given"),
            Step::StartAgain(other) => {
                while !here.claim(other) {
                    Explored::pause();
                }
                // SAFETY: that nobody uses the stack any more is what is tried.
                unsafe { self.registers[other].write(0) };
                self.send(here.start(other, 0));
            }
            Step::Set => {
                self.there.fetch_add(1, Relaxed);
            }
            Step::SetAndWakeAll => {
                self.there.fetch_add(1, Relaxed);
                self.send(self.waiters.wake_all(here));
            }
            Step::LoopUntil(count) => {
                while self.there.load(Relaxed) < count {
                    Explored::pause();
                }
            }
            Step::Wait(how) => return self.wait(here, how),
        }
        None
    }

    fn wait(&self, here: &Here<'_, Explored, L, W, CPUS, TASKS>, how: How) -> Option<Why> {
        // The lock of the list, or the wakeup, brings with it what was written before.
        let there = || self.there.load(Relaxed) != 0;
        let sleeps = match how {
            How::Counted => !there(),
            How::NoteThenLook => {
                self.waiters.enter(here);
                !(there() && self.waiters.leave(here))
            }
            How::AtOnce => self.waiters.enter_unless(here, there),
            How::LookThenNote => {
                let waits = !there();
                if waits {
                    self.waiters.enter(here);
                }
                waits
            }
        };
        sleeps.then_some(Why::Sleeps)
    }
}

impl<W: Way, const CPUS: usize, const TASKS: usize> Case for Machine<W, CPUS, TASKS> {
    fn cpus(&self) -> usize {
        CPUS
    }

    fn cpu(&self, me: usize) {
        // SAFETY: this is the CPU, and nothing interrupts it.
        let here = unsafe { self.scheduler.here(me) };
        let mut halted = (1..=self.halted).contains(&me);
        if let Some(task) = self.begins.filter(|_| me == 0) {
            self.run(&here, task);
        }
        loop {
            if mem::take(&mut halted) || here.about_to_halt() {
                self.halt(&here, me);
                // At the end everybody gets a message.
                if self.all_ended() {
                    break;
                }
            }
            if let Next::Run(task) = here.next(Why::Idle, 0) {
                self.run(&here, task);
            }
        }
    }

    fn end(&self, _said: &mut Vec<usize>) {
        for (task, steps) in self.steps.iter().enumerate() {
            // SAFETY: all have ended.
            let at = unsafe { self.registers[task].read() };
            assert_eq!(at, steps.len() + 1, "steps of task {task}");
        }
    }
}
