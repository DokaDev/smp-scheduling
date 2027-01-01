// SPDX-License-Identifier: GPL-2.0-or-later
//! What a task can wait for while it sleeps: a lock, and a count.
//!
//! `take` says whether the running task has it now. If not, the task is noted and has to sleep, with
//! `next` and `Why::Sleeps`, and then calls `take` again.

use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};

use smp_locks::Lock;
use smp_locks::memory::{Memory, Plain, Word};

use crate::waiters::Waiters;
use crate::way::Way;
use crate::{Calls, Here};

/// In `SleepingLock::holder`, below the number. Always there while somebody is in the list.
const SOMEBODY_WAITS: usize = 1;

/// When a lock is handed over to the first one that waits. Then it belongs to that one before it runs.
/// Otherwise the lock is free when it is given back, and whoever comes first gets it. That is often not the
/// one that was woken.
pub mod handed {
    /// Who was woken and did not get it waits again behind all others.
    pub const NEVER: u8 = 0;
    /// It is never free while somebody waits.
    pub const ALWAYS: u8 = 1;
    /// To one that was woken once and did not get it. That one waits again before all others. So nobody
    /// is woken more than twice for it. If several were woken in vain they get it in the opposite order:
    /// from when one of them waits again, all tasks but two can come before it, each once.
    ///
    /// That holds with `take_if_free` too: as long as one of them waits again it is never free. Before
    /// that, from when one is woken until it asks again, others can take it any number of times.
    pub const AFTER_ONE: u8 = 2;
}

/// A lock that is held by a task and not by a CPU: its holder can sleep and be cut off. `HANDED` is one
/// of `handed`.
#[repr(align(128))]
pub struct SleepingLock<M: Memory, L: Lock<M>, const CPUS: usize, const HANDED: u8> {
    /// Number of the task, + 1, times 2. Or none. And `SOMEBODY_WAITS`.
    holder: M::Word,
    waiters: Waiters<M, L, CPUS>,
}

impl<M: Memory, L: Lock<M>, const CPUS: usize, const HANDED: u8> SleepingLock<M, L, CPUS, HANDED> {
    pub const NEW: Self = {
        assert!(HANDED <= handed::AFTER_ONE);
        Self {
            holder: M::Word::ZERO,
            waiters: Waiters::NEW,
        }
    };

    pub fn take<W: Way, const TASKS: usize>(&self, here: &Here<'_, M, L, W, CPUS, TASKS>) -> bool {
        self.try_take(here) || {
            let me = number(here);
            !self.waiters.enter_unless(here, || self.has_it_or_notes(me))
        }
    }

    /// Without waiting. Also `false` if nobody has it, but others wait for it.
    pub fn try_take<W: Way, const TASKS: usize>(
        &self,
        here: &Here<'_, M, L, W, CPUS, TASKS>,
    ) -> bool {
        let gets = self.holder.load(Relaxed) == 0
            && self
                .holder
                .compare_exchange(0, number(here), Acquire, Relaxed)
                .is_ok();
        if gets && HANDED == handed::AFTER_ONE {
            // Nobody waited any more when it was given back the last time, so it can be one that was
            // woken.
            self.waiters.forget(here);
        }
        gets
    }

    /// Without waiting, and also if others wait for it. Only for a task that is in no list. `false` if
    /// somebody has it, and sometimes if it was given back just now. The note that others wait stays, so
    /// whoever gives it back wakes the first of them.
    ///
    /// A task that asks only like this, in a loop, is promised nothing. What is handed over goes past it:
    /// with `handed::ALWAYS` it gets the lock only when nobody waits.
    pub fn take_if_free<W: Way, const TASKS: usize>(
        &self,
        here: &Here<'_, M, L, W, CPUS, TASKS>,
    ) -> bool {
        let old = self.holder.load(Relaxed);
        let gets = old & !SOMEBODY_WAITS == 0
            && self
                .holder
                .compare_exchange(old, old | number(here), Acquire, Relaxed)
                .is_ok();
        if gets && HANDED == handed::AFTER_ONE {
            // It can be one that was woken. Now it does not ask again.
            self.waiters.forget(here);
        }
        gets
    }

    /// Whether somebody has it and runs on a CPU right now. As long as that is so it can come free
    /// sooner than a task falls asleep and wakes up.
    pub fn holder_runs<W: Way, const TASKS: usize>(
        &self,
        here: &Here<'_, M, L, W, CPUS, TASKS>,
    ) -> bool {
        let holder = (self.holder.load(Relaxed) / 2).checked_sub(1);
        holder.is_some_and(|task| here.is_on_a_cpu(task))
    }

    /// Who has it.
    pub fn holder(&self) -> Option<usize> {
        (self.holder.load(Relaxed) / 2).checked_sub(1)
    }

    /// By the task that has it.
    pub fn give_back<W: Way, const TASKS: usize>(
        &self,
        here: &Here<'_, M, L, W, CPUS, TASKS>,
    ) -> Calls {
        if HANDED != handed::NEVER {
            let me = number(here);
            match self.holder.compare_exchange(me, 0, Release, Relaxed) {
                Ok(_) => return Calls::NOBODY,
                Err(old) => had_it(old, me),
            }
            // Nobody else writes it now: who wants to note something does it behind the same lock, and
            // finds it noted.
            return self.waiters.wake_first_and(here, |first, again| {
                let next = match first {
                    None => 0,
                    Some(task) if again || HANDED == handed::ALWAYS => {
                        ((task + 1) * 2) | SOMEBODY_WAITS
                    }
                    Some(task) => {
                        self.waiters.comes_first(here, task);
                        SOMEBODY_WAITS
                    }
                };
                self.holder.store(next, Release);
            });
        }
        // The note stays, so nobody takes it the short way and loses it.
        let me = number(here);
        let old = self.holder.fetch_add(me.wrapping_neg(), Release);
        had_it(old, me);
        if old & SOMEBODY_WAITS == 0 {
            return Calls::NOBODY;
        }
        self.waiters.wake_first_and(here, |first, _| {
            // Only here it is taken away, behind the same lock behind which it is made.
            if first.is_none() && self.holder.load(Relaxed) & SOMEBODY_WAITS != 0 {
                self.holder
                    .fetch_add(SOMEBODY_WAITS.wrapping_neg(), Relaxed);
            }
        })
    }

    /// Behind the lock of the list. Who gives it back after the note takes this lock too, and finds the
    /// task in the list.
    fn has_it_or_notes(&self, me: usize) -> bool {
        let mut old = self.holder.load(Relaxed);
        loop {
            let holder = old & !SOMEBODY_WAITS;
            if holder == me {
                return true;
            }
            if holder != 0 && old & SOMEBODY_WAITS != 0 {
                return false;
            }
            let new = old | if holder == 0 { me } else { SOMEBODY_WAITS };
            match self.holder.compare_exchange(old, new, Acquire, Relaxed) {
                Ok(_) => return holder == 0,
                Err(newer) => old = newer,
            }
        }
    }
}

/// `old` is what was there when the task `me` gave it back.
fn had_it(old: usize, me: usize) {
    let task = me / 2 - 1;
    assert!(
        old & !SOMEBODY_WAITS == me,
        "task {task} gives back a lock that it does not have"
    );
}

fn number<M: Memory, L: Lock<M>, W: Way, const CPUS: usize, const TASKS: usize>(
    here: &Here<'_, M, L, W, CPUS, TASKS>,
) -> usize {
    (here.running().expect("a task waits") + 1) * 2
}

/// So many can be taken without waiting. What is given while nobody waits is there for who comes later.
#[repr(align(128))]
pub struct Count<M: Memory, L: Lock<M>, const CPUS: usize> {
    /// Behind the lock of the list.
    there: M::Plain,
    waiters: Waiters<M, L, CPUS>,
}

impl<M: Memory, L: Lock<M>, const CPUS: usize> Count<M, L, CPUS> {
    /// None are there.
    pub const NEW: Self = Self {
        there: M::Plain::ZERO,
        waiters: Waiters::NEW,
    };

    pub fn take<W: Way, const TASKS: usize>(&self, here: &Here<'_, M, L, W, CPUS, TASKS>) -> bool {
        // SAFETY: behind the lock of the list.
        !self.waiters.enter_unless(here, || unsafe {
            let there = self.there.read();
            if there > 0 {
                self.there.write(there - 1);
            }
            there > 0
        })
    }

    pub fn give<W: Way, const TASKS: usize>(&self, here: &Here<'_, M, L, W, CPUS, TASKS>) -> Calls {
        // SAFETY: as above.
        self.waiters.wake_first_and(here, |_, _| unsafe {
            self.there.write(self.there.read() + 1);
        })
    }
}
