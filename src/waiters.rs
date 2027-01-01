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
//!
//! If the thing is behind a `SleepingLock`, a task that has the lock and does not find it goes on like
//! this: `enter`, give the lock back, sleep, `leave` whatever that says, take the lock, look again.

use smp_locks::Lock;
use smp_locks::memory::Memory;

use crate::list::List;
use crate::scheduler::Apart;
use crate::way::Way;
use crate::{Calls, Here};

/// What is noted about a task. Below `WAITS` it is in no list.
const NOTHING: usize = 0;
/// It was woken, and if it does not get what it waited for it waits before all others.
const COMES_FIRST: usize = 1;
const WAITS: usize = 2;
const WAITS_AGAIN: usize = WAITS + COMES_FIRST;

/// For a task that ends. Otherwise the next one with this number has the note.
pub(crate) fn waits_for_nothing(task: usize, noted: usize) {
    assert!(
        noted < WAITS,
        "task {task} ends and is still in a list of those who wait"
    );
    assert!(
        noted == NOTHING,
        "task {task} ends, and has not asked again for the lock for which it was woken"
    );
}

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

    /// The running task waits. It has to look again, and then either `leave` or sleep. A task waits in one
    /// list at a time: until it has left this one, also after it has slept, it takes no `SleepingLock` and no
    /// `Count`. The wakeup can have been meant for something else, and then it is still in this list.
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
            let links = |task| here.waits(task);
            // SAFETY: behind the lock, and a task waits in one list at a time.
            unsafe {
                let noted = here.noted(task);
                if waits && noted < WAITS {
                    if noted == COMES_FIRST {
                        tasks.prepend(links, task);
                    } else {
                        tasks.append(links, task);
                    }
                    here.note(task, noted + WAITS);
                } else if !waits && noted != NOTHING {
                    if noted >= WAITS {
                        tasks.take_out(links, task);
                    }
                    here.note(task, NOTHING);
                }
            }
            waits
        })
    }

    /// The running task does not wait any more. `false` if somebody has taken it out already: then its
    /// wakeup has come or is about to come. If it has not slept since `enter`, it has to sleep once to use
    /// that up. If it has, it must not: perhaps that was this wakeup. One that is left over only ends a
    /// later sleep too early. What that means for a sleep until a time stands at `Why::SleepsUntil`.
    pub fn leave<W: Way, const TASKS: usize>(&self, here: &Here<'_, M, L, W, CPUS, TASKS>) -> bool {
        let task = here.running().expect("a task waits");
        // SAFETY: behind the lock.
        self.locked(here.cpu(), |tasks| unsafe {
            let noted = here.noted(task) >= WAITS;
            if noted {
                tasks.take_out(|task| here.waits(task), task);
                here.note(task, NOTHING);
            }
            noted
        })
    }

    /// Wakes the one that has waited longest.
    pub fn wake_first<W: Way, const TASKS: usize>(
        &self,
        here: &Here<'_, M, L, W, CPUS, TASKS>,
    ) -> Calls {
        self.wake_first_and(here, |_, _| ())
    }

    /// The same. Who it is, if anybody waits, and whether it was woken before in vain, is told behind the
    /// lock of the list.
    pub(crate) fn wake_first_and<W: Way, const TASKS: usize>(
        &self,
        here: &Here<'_, M, L, W, CPUS, TASKS>,
        tell: impl FnOnce(Option<usize>, bool),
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
            match self.take_first(here, |_, _| ()) {
                Some(task) => calls = calls.and(here.wake(task)),
                None => break,
            }
        }
        calls
    }

    fn take_first<W: Way, const TASKS: usize>(
        &self,
        here: &Here<'_, M, L, W, CPUS, TASKS>,
        tell: impl FnOnce(Option<usize>, bool),
    ) -> Option<usize> {
        // SAFETY: behind the lock.
        self.locked(here.cpu(), |tasks| unsafe {
            let first = tasks.take_first(|task| here.waits(task));
            let mut again = false;
            if let Some(task) = first {
                again = here.noted(task) == WAITS_AGAIN;
                here.note(task, NOTHING);
            }
            tell(first, again);
            first
        })
    }

    /// For a task that was just taken out, behind the same lock. It has to come back with `enter_unless`
    /// or to `forget` this.
    pub(crate) fn comes_first<W: Way, const TASKS: usize>(
        &self,
        here: &Here<'_, M, L, W, CPUS, TASKS>,
        task: usize,
    ) {
        // SAFETY: behind the lock.
        unsafe { here.note(task, COMES_FIRST) };
    }

    /// The running task is in no list, and does not come back.
    pub(crate) fn forget<W: Way, const TASKS: usize>(&self, here: &Here<'_, M, L, W, CPUS, TASKS>) {
        let task = here.running().expect("a task waited");
        // SAFETY: others write this only while the task is in a list, and then it is not allowed to be here.
        unsafe {
            assert!(
                here.noted(task) < WAITS,
                "task {task} takes a lock while it waits in another list"
            );
            here.note(task, NOTHING);
        }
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
