// SPDX-License-Identifier: GPL-2.0-or-later
//! Tasks one behind the other. The links lie with the tasks, so no list can be full, and a task is in
//! one list at a time for each pair of links that it has.

use smp_locks::memory::{Memory, Plain};

const NOBODY: usize = 0;

pub struct List<M: Memory> {
    /// Numbers of tasks, + 1. Without a first one the last one is old.
    first: M::Plain,
    last: M::Plain,
}

/// Numbers of tasks, + 1. Old in the last task of a list, and in the first one.
pub struct Links<M: Memory> {
    behind: M::Plain,
    before: M::Plain,
}

impl<M: Memory> Links<M> {
    pub const NEW: Self = Self {
        behind: M::Plain::ZERO,
        before: M::Plain::ZERO,
    };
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
    /// As above, and the task is in no list with these links.
    #[inline]
    pub unsafe fn append<'a>(&self, links: impl Fn(usize) -> &'a Links<M>, task: usize) {
        // SAFETY: the caller sees to it.
        unsafe {
            if self.is_empty() {
                self.first.write(task + 1);
            } else {
                let last = self.last.read();
                links(last - 1).behind.write(task + 1);
                links(task).before.write(last);
            }
            self.last.write(task + 1);
        }
    }

    /// In front of all others.
    ///
    /// # Safety
    /// As for `append`.
    #[inline]
    pub unsafe fn prepend<'a>(&self, links: impl Fn(usize) -> &'a Links<M>, task: usize) {
        // SAFETY: the caller sees to it.
        unsafe {
            if self.is_empty() {
                self.last.write(task + 1);
            } else {
                let first = self.first.read();
                links(first - 1).before.write(task + 1);
                links(task).behind.write(first);
            }
            self.first.write(task + 1);
        }
    }

    /// The one that has been in it longest.
    ///
    /// # Safety
    /// As above.
    #[inline]
    pub unsafe fn take_first<'a>(&self, links: impl Fn(usize) -> &'a Links<M>) -> Option<usize> {
        // SAFETY: the caller sees to it.
        unsafe {
            let first = self.first.read().checked_sub(1)?;
            let behind = if self.last.read() == first + 1 {
                NOBODY
            } else {
                links(first).behind.read()
            };
            self.first.write(behind);
            Some(first)
        }
    }

    /// The one that came last.
    ///
    /// # Safety
    /// As above.
    #[inline]
    pub unsafe fn take_last<'a>(&self, links: impl Fn(usize) -> &'a Links<M>) -> Option<usize> {
        // SAFETY: the caller sees to it.
        unsafe {
            let first = self.first.read().checked_sub(1)?;
            let last = self.last.read() - 1;
            if first == last {
                self.first.write(NOBODY);
            } else {
                self.last.write(links(last).before.read());
            }
            Some(last)
        }
    }

    /// The first one of which `wanted` is true.
    ///
    /// # Safety
    /// As above.
    pub unsafe fn take_if<'a>(
        &self,
        links: impl Fn(usize) -> &'a Links<M>,
        wanted: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        // SAFETY: the caller sees to it.
        unsafe {
            let first = self.first.read().checked_sub(1)?;
            let last = self.last.read() - 1;
            let mut at = first;
            while !wanted(at) {
                if at == last {
                    return None;
                }
                at = links(at).behind.read() - 1;
            }
            self.take_out(links, at);
            Some(at)
        }
    }

    /// This one.
    ///
    /// # Safety
    /// As above, and the task is in this list.
    pub unsafe fn take_out<'a>(&self, links: impl Fn(usize) -> &'a Links<M>, task: usize) {
        // SAFETY: the caller sees to it.
        unsafe {
            if self.first.read() == task + 1 {
                self.take_first(links);
            } else if self.last.read() == task + 1 {
                self.take_last(links);
            } else {
                let Links { behind, before } = links(task);
                let (behind, before) = (behind.read(), before.read());
                links(before - 1).behind.write(behind);
                links(behind - 1).before.write(before);
            }
        }
    }
}
