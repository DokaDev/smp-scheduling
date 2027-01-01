// SPDX-License-Identifier: GPL-2.0-or-later
//! The ready tasks, and the state of each CPU and of each task.
//!
//! A task is ready and in the queue, or a CPU runs it, or it sleeps, or its number is free. In between,
//! from `next` to `left`, it belongs to the CPU that leaves it.

use core::marker::PhantomData;
use core::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};

use smp_locks::Lock;
use smp_locks::memory::{Memory, Plain, Word};

use crate::list::List;
use crate::way::{Noted, Saved, Way};
use crate::{Calls, Next, Time, Timer, Why};

/// In place of the number of a task, + 1.
const NOBODY: usize = 0;

/// Count of wakeups of a task that sleeps: one less than none.
const ASLEEP: usize = usize::MAX;

const FREE: usize = 0;
const USED: usize = 1;

/// What `left` does with a task. In `Cpu::leaves` it stands below the number.
const PUT_BACK: usize = 1;
const PUT_TO_SLEEP: usize = 2;
const SET_FREE: usize = 3;
const KINDS: usize = 4;

#[repr(align(128))]
pub(crate) struct Apart<T>(pub T);

#[repr(align(128))]
struct Task<M: Memory> {
    /// Those that have come and were not used yet, or `ASLEEP`.
    wakeups: M::Word,
    used: M::Word,
    /// The one behind it in the queue.
    next: M::Plain,
    /// The one behind it in a list of those who wait. Another link: a task that has noted there that it
    /// is about to sleep can still be cut off.
    waits: M::Plain,
    /// Of those that sleep until a time: the time, and who is next on that CPU.
    until: M::Plain,
    later: M::Plain,
    /// The CPU that ran it last.
    last: M::Plain,
}

/// Used by this CPU alone.
#[repr(align(128))]
struct Cpu<M: Memory> {
    running: M::Plain,
    /// When its turn began.
    began: M::Plain,
    /// The task that `left` is about, times `KINDS`, and what becomes of it. Or 0.
    leaves: M::Plain,
    /// What `left` returns beside its own.
    calls: M::Plain,
    /// First of those that sleep until a time, the earliest first.
    sleepers: M::Plain,
}

#[repr(align(128))]
struct Queue<M: Memory, L: Lock<M>, const CPUS: usize> {
    lock: L,
    tasks: List<M>,
    /// CPUs that have found it empty and wait for a message, bits. Behind the lock like the tasks: who
    /// puts one in sees every CPU that has looked before, and who looks later sees the task.
    halted: M::Plain,
    places: [Apart<L::Place>; CPUS],
}

/// For at most 64 CPUs.
pub struct Scheduler<M: Memory, L: Lock<M>, W: Way, const CPUS: usize, const TASKS: usize> {
    queue: Queue<M, L, CPUS>,
    cpus: [Cpu<M>; CPUS],
    tasks: [Task<M>; TASKS],
    turn: M::Word,
    way: PhantomData<fn() -> W>,
}

impl<M: Memory, L: Lock<M>, W: Way, const CPUS: usize, const TASKS: usize>
    Scheduler<M, L, W, CPUS, TASKS>
{
    /// No task exists, and no CPU has one. All numbers are free.
    pub const NEW: Self = {
        assert!(CPUS <= usize::BITS as usize);
        Self {
            queue: Queue {
                lock: L::NEW,
                tasks: List::NEW,
                halted: M::Plain::ZERO,
                places: [const { Apart(L::NEW_PLACE) }; CPUS],
            },
            cpus: [const {
                Cpu {
                    running: M::Plain::ZERO,
                    began: M::Plain::ZERO,
                    leaves: M::Plain::ZERO,
                    calls: M::Plain::ZERO,
                    sleepers: M::Plain::ZERO,
                }
            }; CPUS],
            tasks: [const {
                Task {
                    wakeups: M::Word::ZERO,
                    used: M::Word::ZERO,
                    next: M::Plain::ZERO,
                    waits: M::Plain::ZERO,
                    until: M::Plain::ZERO,
                    later: M::Plain::ZERO,
                    last: M::Plain::ZERO,
                }
            }; TASKS],
            turn: M::Word::ZERO,
            way: PhantomData,
        }
    };

    /// How long a turn is. Before that it is over at once.
    pub fn set_turn(&self, turn: Time) {
        self.turn.store(turn, Relaxed);
    }

    /// What the CPU with this number has to do with the tasks.
    ///
    /// # Safety
    /// The caller runs on this CPU, with interrupts off for as long as it uses what it gets, and uses
    /// one at a time. After `next` has returned something else than `Same`, `left` is the next call on
    /// this CPU. The scheduler, and every list and lock that is used with it, stays where it is from the
    /// first call on.
    #[inline(always)]
    pub unsafe fn here(&self, cpu: usize) -> Here<'_, M, L, W, CPUS, TASKS> {
        Here {
            all: self,
            cpu,
            stays: PhantomData,
        }
    }
}

/// A CPU and the tasks. See [`Scheduler::here`].
pub struct Here<'a, M: Memory, L: Lock<M>, W: Way, const CPUS: usize, const TASKS: usize> {
    all: &'a Scheduler<M, L, W, CPUS, TASKS>,
    cpu: usize,
    /// Not to be given to another CPU.
    stays: PhantomData<*const ()>,
}

impl<M: Memory, L: Lock<M>, W: Way, const CPUS: usize, const TASKS: usize>
    Here<'_, M, L, W, CPUS, TASKS>
{
    /// The task that this CPU runs.
    #[inline]
    pub fn running(&self) -> Option<usize> {
        // SAFETY: only this CPU uses it.
        unsafe { self.me().running.read() }.checked_sub(1)
    }

    /// Whether the number was free. Then it is the caller's, and so is the stack: whoever had it before
    /// has left it.
    pub fn claim(&self, task: usize) -> bool {
        self.all.tasks[task]
            .used
            .compare_exchange(FREE, USED, Acquire, Relaxed)
            .is_ok()
    }

    /// A task with a claimed number, ready from now on. It begins on the CPU `on` if there is a choice.
    pub fn start(&self, task: usize, on: usize) -> Calls {
        // SAFETY: the number was claimed, and nobody else knows the task before it is in the queue.
        unsafe { self.all.tasks[task].last.write(on) };
        self.put(task)
    }

    pub fn next(&self, why: Why, now: Time) -> Next {
        let me = self.me();
        let old = self.running();
        let sleeps = matches!(why, Why::Sleeps | Why::SleepsUntil(_));
        if sleeps && old.is_some_and(|task| self.uses_wakeup(task)) {
            return Next::Same;
        }
        let next = self.take();
        if next.is_none() && matches!(why, Why::GivesUp | Why::Idle) {
            // SAFETY: only this CPU uses what belongs to it.
            unsafe { me.began.write(now) };
            return Next::Same;
        }
        if let (Why::SleepsUntil(until), Some(task)) = (why, old) {
            self.sleeps_until(task, until);
        }
        // SAFETY: as above. The task that was taken out of the queue is this CPU's too.
        unsafe {
            me.running.write(next.map_or(NOBODY, |task| task + 1));
            me.began.write(now);
            if let Some(task) = next {
                self.all.tasks[task].last.write(self.cpu);
            }
        }
        if let Some(task) = old {
            let then = match why {
                Why::Ends => SET_FREE,
                _ if sleeps => PUT_TO_SLEEP,
                _ => PUT_BACK,
            };
            match W::SAVED {
                // SAFETY: as above.
                Saved::PutBackByLeft => unsafe { me.leaves.write(task * KINDS + then) },
                Saved::NotLookedAt => {
                    let Calls(calls) = self.leave(task, then);
                    // SAFETY: as above.
                    unsafe { me.calls.write(calls) };
                }
            }
        }
        next.map_or(Next::Nothing, Next::Run)
    }

    /// The registers of the task that ran before are saved, and this CPU is on another stack.
    pub fn left(&self) -> Calls {
        let me = self.me();
        // SAFETY: only this CPU uses what belongs to it.
        let (leaves, calls) = unsafe {
            let before = (me.leaves.read(), me.calls.read());
            me.leaves.write(0);
            me.calls.write(0);
            before
        };
        match leaves {
            0 => Calls(calls),
            _ => self.leave(leaves / KINDS, leaves % KINDS),
        }
    }

    /// One wakeup for this task. If it sleeps, it is ready now. Otherwise the wakeup counts the next
    /// time it is about to sleep.
    pub fn wake(&self, task: usize) -> Calls {
        // Release: what the waker did before is seen by the task. Acquire: its registers are saved.
        if self.all.tasks[task].wakeups.fetch_add(1, AcqRel) == ASLEEP {
            self.put(task)
        } else {
            Calls::NOBODY
        }
    }

    /// The last look before the CPU halts. If it is true, no task was ready, and who puts one into the
    /// queue from now on calls this CPU or another one that has halted.
    pub fn about_to_halt(&self) -> bool {
        // SAFETY: called behind the lock, like the other one.
        let look = |queue: &Queue<M, L, CPUS>| unsafe { queue.tasks.is_empty() };
        // SAFETY: as above.
        let note = |queue: &Queue<M, L, CPUS>| unsafe {
            queue.halted.write(queue.halted.read() | self.bit());
        };
        match W::NOTED {
            Noted::BeforeLastLook => self.locked(|queue| {
                let empty = look(queue);
                if empty {
                    note(queue);
                }
                empty
            }),
            Noted::AfterLastLook => {
                let empty = self.locked(look);
                if empty {
                    self.locked(note);
                }
                empty
            }
        }
    }

    /// The timer has to come at this time at the latest.
    pub fn due(&self) -> Option<Time> {
        let me = self.me();
        // SAFETY: only this CPU uses what belongs to it, and the tasks that sleep until a time here.
        let (began, wakes) = unsafe {
            let first = me.sleepers.read().checked_sub(1);
            (
                me.began.read(),
                first.map(|task| self.all.tasks[task].until.read()),
            )
        };
        let over = self.running().map(|_| self.turn_ends(began));
        [over, wakes].into_iter().flatten().min()
    }

    /// The timer has come, or something else: wakes the tasks whose time it is.
    pub fn timer(&self, now: Time) -> Timer {
        let me = self.me();
        let mut calls = Calls::NOBODY;
        loop {
            // SAFETY: as in `due`.
            let task = unsafe {
                let Some(first) = me.sleepers.read().checked_sub(1) else {
                    break;
                };
                let task = &self.all.tasks[first];
                if task.until.read() > now {
                    break;
                }
                me.sleepers.write(task.later.read());
                first
            };
            calls = calls.and(self.wake(task));
        }
        // SAFETY: only this CPU uses it.
        let began = unsafe { me.began.read() };
        Timer {
            calls,
            over: self.running().is_some() && self.turn_ends(began) <= now,
        }
    }

    pub(crate) fn cpu(&self) -> usize {
        self.cpu
    }

    /// The link of a task for lists of those who wait.
    pub(crate) fn waits(&self, task: usize) -> &M::Plain {
        &self.all.tasks[task].waits
    }

    fn me(&self) -> &Cpu<M> {
        &self.all.cpus[self.cpu]
    }

    fn bit(&self) -> usize {
        1 << self.cpu
    }

    fn turn_ends(&self, began: Time) -> Time {
        began.saturating_add(self.all.turn.load(Relaxed))
    }

    fn locked<R>(&self, work: impl FnOnce(&Queue<M, L, CPUS>) -> R) -> R {
        let queue = &self.all.queue;
        let Apart(place) = &queue.places[self.cpu];
        // SAFETY: the place belongs to this CPU, interrupts are off, and the scheduler stays where it is.
        unsafe {
            queue.lock.lock(place);
            let result = work(queue);
            queue.lock.unlock(place);
            result
        }
    }

    fn take(&self) -> Option<usize> {
        self.locked(|queue| {
            // SAFETY: behind the lock.
            unsafe {
                let halted = queue.halted.read();
                if halted & self.bit() != 0 {
                    queue.halted.write(halted & !self.bit());
                }
                queue.tasks.take_first(|task| &self.all.tasks[task].next)
            }
        })
    }

    /// The task is ready, and nobody runs on its stack any more.
    fn put(&self, task: usize) -> Calls {
        // SAFETY: whoever makes a task ready is the only one who uses it until it is in the queue.
        let last = unsafe { self.all.tasks[task].last.read() };
        self.locked(|queue| {
            // SAFETY: behind the lock.
            unsafe {
                queue.tasks.append(|task| &self.all.tasks[task].next, task);
                let halted = queue.halted.read();
                if halted == 0 {
                    return Calls::NOBODY;
                }
                // This one was halted until an interrupt came, and looks again after it.
                let cpu = [self.cpu, last]
                    .into_iter()
                    .find(|cpu| halted >> cpu & 1 != 0)
                    .unwrap_or(halted.trailing_zeros() as usize);
                queue.halted.write(halted & !(1 << cpu));
                if cpu == self.cpu {
                    Calls::NOBODY
                } else {
                    Calls::one(cpu)
                }
            }
        })
    }

    fn leave(&self, task: usize, then: usize) -> Calls {
        match then {
            PUT_BACK => self.put(task),
            // Release: the registers are saved. Acquire: what was done before a wakeup that has come.
            PUT_TO_SLEEP if self.all.tasks[task].wakeups.fetch_add(ASLEEP, AcqRel) == 0 => {
                Calls::NOBODY
            }
            PUT_TO_SLEEP => self.put(task),
            _ => {
                self.all.tasks[task].used.store(FREE, Release);
                Calls::NOBODY
            }
        }
    }

    /// Whether a wakeup was there. Nobody but the task itself makes them fewer.
    fn uses_wakeup(&self, task: usize) -> bool {
        let wakeups = &self.all.tasks[task].wakeups;
        // Not a read and a write: a wakeup in between would be lost.
        wakeups.load(Relaxed) != 0 && wakeups.fetch_add(ASLEEP, Acquire) != 0
    }

    fn sleeps_until(&self, task: usize, until: Time) {
        // SAFETY: as in `due`.
        unsafe {
            self.all.tasks[task].until.write(until);
            let mut before = &self.me().sleepers;
            loop {
                let next = before.read();
                match next.checked_sub(1).map(|next| &self.all.tasks[next]) {
                    Some(other) if other.until.read() <= until => before = &other.later,
                    _ => break self.all.tasks[task].later.write(next),
                }
            }
            before.write(task + 1);
        }
    }
}
