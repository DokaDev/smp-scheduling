// SPDX-License-Identifier: GPL-2.0-or-later
//! Tasks one behind the other. The links lie with the tasks, so a task is in one list at a time and no
//! list can be full.

use smp_locks::memory::{Memory, Plain};

const NOBODY: usize = 0;

pub struct List<M: Memory> {
    /// Numbers of tasks, + 1.
    first: M::Plain,
    /// Old if there is no first one.
    last: M::Plain,
}

impl<M: Memory> List<M> {
    pub const NEW: Self = Self {
        first: M::Plain::ZERO,
        last: M::Plain::ZERO,
    };

    /// # Safety
    /// As for all here: one CPU at a time uses the list and the links of the tasks in it.
    #[inline]
    pub unsafe fn is_empty(&self) -> bool {
        // SAFETY: the caller sees to it.
        unsafe { self.first.read() == NOBODY }
    }

    /// # Safety
    /// As above, and the task is in no list.
    #[inline]
    pub unsafe fn append<'a>(&self, link: impl Fn(usize) -> &'a M::Plain, task: usize) {
        // SAFETY: the caller sees to it.
        unsafe {
            link(task).write(NOBODY);
            if self.is_empty() {
                self.first.write(task + 1);
            } else {
                link(self.last.read() - 1).write(task + 1);
            }
            self.last.write(task + 1);
        }
    }

    /// The one that has been in it longest.
    ///
    /// # Safety
    /// As above.
    #[inline]
    pub unsafe fn take_first<'a>(&self, link: impl Fn(usize) -> &'a M::Plain) -> Option<usize> {
        // SAFETY: the caller sees to it.
        unsafe {
            let first = self.first.read().checked_sub(1)?;
            self.first.write(link(first).read());
            Some(first)
        }
    }

    /// Whether the task was in it.
    ///
    /// # Safety
    /// As above.
    pub unsafe fn remove<'a>(&self, link: impl Fn(usize) -> &'a M::Plain, task: usize) -> bool
    where
        M::Plain: 'a,
    {
        // SAFETY: the caller sees to it.
        unsafe {
            let mut before = NOBODY;
            let mut at = self.first.read();
            while at != NOBODY && at != task + 1 {
                before = at;
                at = link(at - 1).read();
            }
            if at == NOBODY {
                return false;
            }
            let behind = link(task).read();
            if before == NOBODY {
                self.first.write(behind);
            } else {
                link(before - 1).write(behind);
            }
            if behind == NOBODY {
                self.last.write(before);
            }
            true
        }
    }
}
