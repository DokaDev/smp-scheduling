// SPDX-License-Identifier: GPL-2.0-or-later
//! Tasks that wait for the same thing, in the order in which they came.
//!
//! A task that notes here that it waits sleeps afterwards with `next` and `Why::Sleeps`. Between the
//! two it can be woken or cut off, and nothing is lost by that: wakeups are counted. What can be lost
//! is what happens between its look at the thing and its note. So it notes first and looks again, or
//! does both behind the lock of the list.
//!
//! When it runs again it looks again, with the same call. A wakeup that was meant for something else
//! then does no harm: the task is still in the list and keeps its place.

use smp_locks::Lock;
use smp_locks::memory::Memory;

use crate::list::List;
use crate::scheduler::Apart;
use crate::way::Way;
use crate::{Calls, Here};

#[repr(align(128))]
pub struct Waiters<M: Memory, L: Lock<M>, const CPUS: usize> {
    lock: L,
    tasks: List<M>,
    places: [Apart<L::Place>; CPUS],
}

impl<M: Memory, L: Lock<M>, const CPUS: usize> Waiters<M, L, CPUS> {
    pub const NEW: Self = Self {
        lock: L::NEW,
        tasks: List::NEW,
        places: [const { Apart(L::NEW_PLACE) }; CPUS],
    };

    /// The running task waits. It has to look again, and then either `leave` or sleep.
    pub fn enter<W: Way, const TASKS: usize>(&self, here: &Here<'_, M, L, W, CPUS, TASKS>) {
        let waits = self.enter_unless(here, || false);
        debug_assert!(waits);
    }

    /// The running task waits, unless `there` says that what it waits for is there. Returns whether it
    /// has to sleep now, and then to call this again. Who changes what `there` looks at wakes afterwards.
    pub fn enter_unless<W: Way, const TASKS: usize>(
        &self,
        here: &Here<'_, M, L, W, CPUS, TASKS>,
        there: impl FnOnce() -> bool,
    ) -> bool {
        let task = here.running().expect("a task waits");
        self.locked(here.cpu(), |tasks| {
            let waits = !there();
            // SAFETY: behind the lock, and a task waits in one list at a time.
            unsafe {
                if waits != here.is_noted(task) {
                    if waits {
                        tasks.append(|task| here.waits(task), task);
                    } else {
                        tasks.take_out(|task| here.waits(task), task);
                    }
                    here.note(task, waits);
                }
            }
            waits
        })
    }

    /// The running task does not wait any more. `false` if somebody has taken it out already: then its
    /// wakeup has come or is about to come, and it has to sleep once to use it up.
    pub fn leave<W: Way, const TASKS: usize>(&self, here: &Here<'_, M, L, W, CPUS, TASKS>) -> bool {
        let task = here.running().expect("a task waits");
        // SAFETY: behind the lock.
        self.locked(here.cpu(), |tasks| unsafe {
            let noted = here.is_noted(task);
            if noted {
                tasks.take_out(|task| here.waits(task), task);
                here.note(task, false);
            }
            noted
        })
    }

    /// Wakes the one that has waited longest.
    pub fn wake_first<W: Way, const TASKS: usize>(
        &self,
        here: &Here<'_, M, L, W, CPUS, TASKS>,
    ) -> Calls {
        self.wake_first_and(here, |_| ())
    }

    /// The same. Who it is, if anybody waits, is told behind the lock of the list.
    pub(crate) fn wake_first_and<W: Way, const TASKS: usize>(
        &self,
        here: &Here<'_, M, L, W, CPUS, TASKS>,
        tell: impl FnOnce(Option<usize>),
    ) -> Calls {
        match self.take_first(here, tell) {
            Some(task) => here.wake(task),
            None => Calls::NOBODY,
        }
    }

    /// Wakes those who wait now. Who comes meanwhile may be among them.
    pub fn wake_all<W: Way, const TASKS: usize>(
        &self,
        here: &Here<'_, M, L, W, CPUS, TASKS>,
    ) -> Calls {
        let mut calls = Calls::NOBODY;
        // At most as many as there are tasks: one that is woken can come back at once.
        for _ in 0..TASKS {
            match self.take_first(here, |_| ()) {
                Some(task) => calls = calls.and(here.wake(task)),
                None => break,
            }
        }
        calls
    }

    fn take_first<W: Way, const TASKS: usize>(
        &self,
        here: &Here<'_, M, L, W, CPUS, TASKS>,
        tell: impl FnOnce(Option<usize>),
    ) -> Option<usize> {
        // SAFETY: behind the lock.
        self.locked(here.cpu(), |tasks| unsafe {
            let first = tasks.take_first(|task| here.waits(task));
            if let Some(task) = first {
                here.note(task, false);
            }
            tell(first);
            first
        })
    }

    fn locked<R>(&self, cpu: usize, work: impl FnOnce(&List<M>) -> R) -> R {
        let Apart(place) = &self.places[cpu];
        // SAFETY: the place belongs to this CPU, and as long as somebody has a `Here` interrupts are
        // off and it is in no other call.
        unsafe {
            self.lock.lock(place);
            let result = work(&self.tasks);
            self.lock.unlock(place);
            result
        }
    }
}
