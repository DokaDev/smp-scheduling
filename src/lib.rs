// SPDX-License-Identifier: GPL-2.0-or-later
//! Which CPU runs which task, and how a task that waits is put to sleep and woken.
//!
//! This only decides. CPUs and tasks are numbers, the time is given, and nothing here knows registers,
//! stacks or interrupts. Whoever calls it does what comes out:
//!
//! - [`Here::next`] says what the CPU has to do next. If that is somebody else, the caller switches to
//!   the other stack and calls [`Here::left`] there before anything else, on a new stack too. Interrupts
//!   are off from before `next` until after `left`.
//! - A CPU without a task is on a stack of its own. There it goes round: [`Here::about_to_halt`], halt if
//!   that is true, [`Here::next`] with [`Why::Idle`]. After every interrupt too: if a task becomes ready
//!   in an interrupt on a CPU that has halted, this CPU may be the one that has to run it, and nobody is
//!   called.
//! - [`Calls`] are the CPUs that need a message. What the message says does not matter, it only has to
//!   end a halt.
//! - The timer is set to [`Here::due`], and when it comes, [`Here::timer`] is called.
//!
//! Memory is touched only through [`Memory`](smp_locks::memory::Memory), nothing allocates, and
//! everything begins as a constant.
#![no_std]

mod list;
pub mod scheduler;
pub mod sleeping;
pub mod waiters;
pub mod way;

pub use scheduler::{Here, Scheduler};

/// Where a task is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    /// Nobody has the number.
    Free,
    /// In a queue, or on the way to one.
    Ready,
    /// On this CPU.
    Runs(usize),
    /// This CPU goes on with something else, and `left` has not come yet.
    Leaves(usize),
    Sleeps,
}

/// In any unit, as long as it is the same everywhere. Only times of one CPU are compared.
pub type Time = usize;

/// Why a CPU asks what it has to do next.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    /// The running task lets the others go first, by itself or because its turn is over.
    GivesUp,
    /// The running task waits for a wakeup. If one has come since it last slept, it goes on at once. It
    /// can also go on although nobody meant it, if a wakeup for the task that had the number before comes
    /// late. So it looks again at what it waits for.
    Sleeps,
    /// The same, and the wakeup comes at this time, from the timer of the CPU on which it fell asleep.
    /// Nobody else wakes it meanwhile, not even too late for the task that had the number before. A task
    /// can get there without a mistake of the one that wakes: it has seen what the wakeup is about before
    /// that came, and has gone on without sleeping. Then this sleep ends too early. If the task sleeps
    /// until a time again or ends before the first time has come, that stops with a message.
    SleepsUntil(Time),
    /// The running task has ended. Its number and its stack are free after `left`. It is in no list of
    /// those who wait, and if a lock has woken it, it has asked for that again. This stops with a message
    /// if it is still in a list, or if a lock that is handed over after one has woken it for the first
    /// time. Otherwise nobody notices it, and others that wait for the lock can sleep for good.
    Ends,
    /// No task runs on this CPU.
    Idle,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Next {
    /// The same task goes on, or there still is none. Nothing to switch, and no `left`.
    Same,
    /// To this task.
    Run(usize),
    /// To the stack of the CPU itself.
    Nothing,
}

/// What the interrupt of the timer has to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Timer {
    pub calls: Calls,
    /// The turn of the running task is over: `next` with `GivesUp`.
    pub over: bool,
}

/// A set of CPUs that need a message, never the one that gets it from here.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[must_use = "a CPU that is not called stays halted"]
pub struct Calls(usize);

impl Calls {
    pub const NOBODY: Self = Self(0);

    pub(crate) const fn one(cpu: usize) -> Self {
        Self(1 << cpu)
    }

    pub const fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl Iterator for Calls {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        if self.0 == 0 {
            return None;
        }
        let cpu = self.0.trailing_zeros() as usize;
        self.0 &= self.0 - 1;
        Some(cpu)
    }
}
