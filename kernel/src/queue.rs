// SPDX-License-Identifier: GPL-2.0-or-later
//! One queue of ready tasks for all CPUs, behind one lock. It decides, tasks.rs makes the CPU follow.
//!
//! Interrupts are off in all of it. So nothing on the same CPU can ask for the lock while the CPU holds
//! it, and an interrupt finds the CPU either before a change or after it.

use core::hint;
use core::sync::atomic::{
    AtomicBool, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

use smp_locks::Lock;
use smp_locks::memory::Real;
use smp_locks::read_first::ReadFirst;

use crate::cpu;
use crate::tasks::TASKS;

/// What a CPU has to do next.
pub enum Next {
    Run(usize),
    Halt,
}

#[repr(align(128))]
struct Apart<T>(T);

pub struct Queue {
    lock: Apart<ReadFirst<Real>>,
    /// A ring. These four are used behind the lock only.
    ready: [AtomicUsize; TASKS],
    first: AtomicUsize,
    count: AtomicUsize,
    /// A bit for each CPU that has found nothing and is about to halt, or has halted.
    halted: AtomicUsize,
    /// Whether a CPU is on the stack of the task. Set before it goes there, and cleared by the same one
    /// after it has left.
    in_use: [Apart<AtomicBool>; TASKS],
}

struct Locked<'a>(&'a Queue);

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: taken by `lock`, which alone makes this.
        unsafe { self.0.lock.0.unlock(&()) };
    }
}

impl Queue {
    pub const fn new() -> Self {
        Queue {
            lock: Apart(ReadFirst::NEW),
            ready: [const { AtomicUsize::new(0) }; TASKS],
            first: AtomicUsize::new(0),
            count: AtomicUsize::new(0),
            halted: AtomicUsize::new(0),
            in_use: [const { Apart(AtomicBool::new(false)) }; TASKS],
        }
    }

    fn lock(&self) -> Locked<'_> {
        assert!(!cpu::are_interrupts_on(), "the queue with interrupts on");
        // SAFETY: this lock needs no place.
        unsafe { self.lock.0.lock(&()) };
        Locked(self)
    }

    /// Behind all that are ready.
    pub fn add(&self, task: usize) {
        self.lock().add(task);
    }

    /// `ready` is the task that has the CPU, if it could go on. It gets the CPU again if nobody else is
    /// there.
    ///
    /// A task is in the queue as soon as its CPU wants to leave it, and that takes a while. Whoever gets
    /// it waits for that. Nobody waits in a circle: a CPU waits only for one that has put its task into
    /// the queue before it has put its own there.
    pub fn next(&self, cpu: usize, ready: Option<usize>) -> Next {
        let task = {
            let queue = self.lock();
            if let Some(task) = ready {
                queue.add(task);
            }
            let halted = self.halted.load(Relaxed);
            let Some(task) = queue.take() else {
                self.halted.store(halted | 1 << cpu, Relaxed);
                return Next::Halt;
            };
            self.halted.store(halted & !(1 << cpu), Relaxed);
            task
        };
        if ready != Some(task) {
            let in_use = &self.in_use[task].0;
            while in_use.load(Acquire) {
                hint::spin_loop();
            }
            in_use.store(true, Relaxed);
        }
        Next::Run(task)
    }

    /// The registers of the task are saved, and no CPU is on its stack.
    pub fn left(&self, task: usize) {
        self.in_use[task].0.store(false, Release);
    }

    /// The CPUs that have found nothing since they last had a task, a bit for each. Each is named once.
    pub fn take_halted(&self) -> usize {
        let _queue = self.lock();
        let halted = self.halted.load(Relaxed);
        self.halted.store(0, Relaxed);
        halted
    }
}

impl Locked<'_> {
    fn add(&self, task: usize) {
        let count = self.0.count.load(Relaxed);
        assert!(count < TASKS, "a task is in the queue twice");
        let place = (self.0.first.load(Relaxed) + count) % TASKS;
        self.0.ready[place].store(task, Relaxed);
        self.0.count.store(count + 1, Relaxed);
    }

    /// The one that has waited longest.
    fn take(&self) -> Option<usize> {
        let count = self.0.count.load(Relaxed).checked_sub(1)?;
        let first = self.0.first.load(Relaxed);
        self.0.first.store((first + 1) % TASKS, Relaxed);
        self.0.count.store(count, Relaxed);
        Some(self.0.ready[first].load(Relaxed))
    }
}
