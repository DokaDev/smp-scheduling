// SPDX-License-Identifier: GPL-2.0-or-later
//! How the tasks are shared among the CPUs. Parameters of the type: nothing of this is looked at while
//! the kernel runs.

/// What keeps a task from running on two stacks at once: it gives up or is woken while the CPU it ran on
/// still saves its registers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Saved {
    /// Nobody else sees the task before `left`. The CPU that ran it puts it back there.
    PutBackByLeft,
    /// Nothing. To see it go wrong.
    NotLookedAt,
}

pub trait Way: 'static {
    const SAVED: Saved = Saved::PutBackByLeft;
}

/// All ready tasks in one queue, behind one lock.
pub struct OneQueue;

impl Way for OneQueue {}

/// For a try that has to go wrong.
pub struct NothingWaitsForLeft;

impl Way for NothingWaitsForLeft {
    const SAVED: Saved = Saved::NotLookedAt;
}
