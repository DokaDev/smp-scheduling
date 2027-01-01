// SPDX-License-Identifier: GPL-2.0-or-later
//! The stacks. Each CPU has three, each task has one, and the page below each of them is not mapped.

use core::cell::UnsafeCell;
use core::fmt;
use core::ops::Range;

use crate::cpu::MOST;
use crate::memory;
use crate::tasks::TASKS;

const GUARD: usize = 4096;
/// Of one CPU. With the guard pages: 32, 16 and 16 KiB.
const SIZE: usize = 64 << 10;
/// Of one task, with the guard page.
const TASK_SIZE: usize = 20 << 10;

#[repr(C, align(4096))]
pub struct Stacks<const SIZE: usize>(UnsafeCell<[u8; SIZE]>);

// SAFETY: one CPU at a time uses a stack, as a stack: the one it belongs to, or the one that runs the
// task.
unsafe impl<const SIZE: usize> Sync for Stacks<SIZE> {}

pub static STACKS: [Stacks<SIZE>; MOST] = [const { Stacks(UnsafeCell::new([0; SIZE])) }; MOST];
static OF_TASKS: [Stacks<TASK_SIZE>; TASKS] =
    [const { Stacks(UnsafeCell::new([0; TASK_SIZE])) }; TASKS];

/// Distance between the stacks of two CPUs. The main stack of each is the last one.
pub const STRIDE: usize = SIZE;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// Also for the machine check, which ends the machine like a double fault.
    DoubleFault,
    Nmi,
    Main,
}

#[derive(Clone, Copy)]
pub enum Stack {
    Cpu(usize, Kind),
    Task(usize),
}

impl Stack {
    pub fn all() -> impl Iterator<Item = Stack> {
        (0..MOST)
            .flat_map(|cpu| {
                [Kind::DoubleFault, Kind::Nmi, Kind::Main].map(|kind| Stack::Cpu(cpu, kind))
            })
            .chain((0..TASKS).map(Stack::Task))
    }

    /// The guard page is the first one.
    fn whole(self) -> Range<u64> {
        let (first, start, end) = match self {
            Stack::Cpu(cpu, kind) => {
                let (start, end) = match kind {
                    Kind::DoubleFault => (0, 16 << 10),
                    Kind::Nmi => (16 << 10, 32 << 10),
                    Kind::Main => (32 << 10, SIZE),
                };
                (&raw const STACKS[cpu] as u64, start, end)
            }
            Stack::Task(task) => (&raw const OF_TASKS[task] as u64, 0, TASK_SIZE),
        };
        first + start as u64..first + end as u64
    }

    pub fn top(self) -> u64 {
        self.whole().end
    }

    pub fn guard(self) -> Range<u64> {
        let first = self.whole().start;
        first..first + GUARD as u64
    }
}

/// Prints the stack that a stack pointer belongs to. While a CPU goes from one task to the next it can still be
/// on the stack of the old one, and then this says so.
pub struct Around(pub u64);

impl fmt::Display for Around {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        // That of an empty stack is its end.
        match Stack::all().find(|stack| stack.whole().contains(&(self.0 - 1))) {
            Some(stack) => write!(f, "{stack}"),
            None => write!(f, "none"),
        }
    }
}

impl fmt::Display for Stack {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let (cpu, kind) = match self {
            Stack::Task(task) => return write!(f, "task of_task={task}"),
            Stack::Cpu(cpu, kind) => (cpu, kind),
        };
        let kind = match kind {
            Kind::DoubleFault => "double_fault",
            Kind::Nmi => "nmi",
            Kind::Main => "main",
        };
        write!(f, "{kind} of_cpu={cpu}")
    }
}

/// Before the other CPUs start, because each keeps what it has read from the tables.
pub fn take_out_guards() {
    for stack in Stack::all() {
        // SAFETY: nobody uses the page. That is what it is for.
        unsafe { memory::unmap(stack.guard().start) };
    }
}

/// Calls itself until the stack is full.
#[inline(never)]
#[allow(unconditional_recursion)]
pub fn fill(depth: u64) -> u64 {
    core::hint::black_box(fill(core::hint::black_box(depth) + 1)) + depth
}
