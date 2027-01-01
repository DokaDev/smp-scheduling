// SPDX-License-Identifier: GPL-2.0-or-later
//! The ready tasks, and the state of each CPU and of each task.
//!
//! A task is ready and in a queue, or a CPU runs it, or it sleeps, or its number is free. In between,
//! from `next` to `left`, it belongs to the CPU that leaves it.

use core::marker::PhantomData;
use core::sync::atomic::Ordering::{self, AcqRel, Acquire, Relaxed, Release, SeqCst};

use smp_locks::Lock;
use smp_locks::memory::{Memory, Plain, Word};

use crate::list::{Links, List};
use crate::waiters::waits_for_nothing;
use crate::way::{Evens, From, Halted, Held, Many, Noted, Queues, Saved, Takes, Way, Which, Woken};
use crate::{Calls, Next, Place, Time, Timer, Why};

/// In place of the number of a task, + 1.
const NOBODY: usize = 0;

/// Count of wakeups of a task that sleeps: one less than none.
const ASLEEP: usize = usize::MAX;

const FREE: usize = 0;
const USED: usize = 1;
/// From here on the number of the task that waits until this one has ended, times 2. Below it whether
/// it has the number now.
const AWAITED: usize = 2;
const HANDED_OVER: usize = 1;

/// Factor of the generator for the time between two comparisons. The upper half of the product is used.
const MIXES: usize = 0x2545_f491_4f6c_dd1d;

/// What `left` does with a task. In `Cpu::leaves` it stands below the number.
const PUT_BACK: usize = 1;
const PUT_TO_SLEEP: usize = 2;
const SET_FREE: usize = 3;
const KINDS: usize = 4;

/// In `Queue::halted`, times the bit of the CPU.
const TIMED: usize = 1 << (usize::BITS / 2);

/// In `Task::last`: it came from another queue and has not run since.
const MOVED: usize = 1 << (usize::BITS - 1);

#[repr(align(128))]
pub(crate) struct Apart<T>(pub T);

#[repr(align(128))]
struct Task<M: Memory> {
    /// Those that have come and were not used yet, or `ASLEEP`.
    wakeups: M::Word,
    used: M::Word,
    /// Whether a CPU is on its stack. Only if somebody looks at that.
    entered: M::Word,
    /// For the queues.
    links: Links<M>,
    /// For lists of those who wait. Others: a task that has noted there that it is about to sleep can
    /// still be cut off.
    waits: Links<M>,
    /// Whether it is in such a list. Behind the lock of that list.
    noted: M::Plain,
    /// Of those that sleep until a time: the time, and who is next on that CPU.
    until: M::Plain,
    later: M::Plain,
    /// Whether it is in such a list. Written by the CPU whose list it is.
    timed: M::Word,
    /// The CPU that ran it last. While it is in a queue, `MOVED` may stand there too.
    last: M::Plain,
}

/// Used by this CPU alone, apart from `halted`.
#[repr(align(128))]
struct Cpu<M: Memory> {
    running: M::Plain,
    /// When its turn began.
    began: M::Plain,
    /// When this CPU last compared its queue with the others.
    evened: M::Plain,
    /// State of its generator, if the time between is by chance. 0 before the first time.
    chance: M::Plain,
    /// The task that `left` is about, times `KINDS`, and what becomes of it. Or 0.
    leaves: M::Plain,
    /// What `left` returns beside its own.
    calls: M::Plain,
    /// First of those that sleep until a time, the earliest first.
    sleepers: M::Plain,
    /// Tasks on the way from the queue of another CPU to the own one.
    hands: List<M>,
    /// Has nothing to do and waits for a message.
    halted: Apart<M::Word>,
}

#[repr(align(128))]
struct Queue<M: Memory, L: Lock<M>, const CPUS: usize> {
    lock: L,
    tasks: List<M>,
    /// CPUs that have found it empty and wait for a message, bits. Behind the lock like the tasks: who
    /// puts one in sees every CPU that has looked before, and who looks later sees the task. Enough if
    /// nobody has to look at more than one queue.
    ///
    /// In the upper half those of them whose timer wakes a task.
    halted: M::Plain,
    /// How many tasks are in it, if there is one for each CPU. Written behind the lock.
    length: M::Word,
    places: [Apart<L::Place>; CPUS],
}

/// For at most 32 CPUs.
pub struct Scheduler<M: Memory, L: Lock<M>, W: Way, const CPUS: usize, const TASKS: usize> {
    /// With one queue only the first one is used.
    queues: [Queue<M, L, CPUS>; CPUS],
    cpus: [Cpu<M>; CPUS],
    tasks: [Task<M>; TASKS],
    /// CPUs that have halted, bits, if all note it in one word.
    halted: Apart<M::Word>,
    turn: Apart<M::Word>,
    way: PhantomData<fn() -> W>,
}

impl<M: Memory, L: Lock<M>, W: Way, const CPUS: usize, const TASKS: usize>
    Scheduler<M, L, W, CPUS, TASKS>
{
    /// No task exists, and no CPU has one. All numbers are free.
    pub const NEW: Self = {
        assert!(CPUS <= usize::BITS as usize / 2);
        let each = matches!(W::QUEUES, Queues::Each);
        let moves = W::TAKES.is_some() || W::EVENS.is_some();
        assert!(each || !moves, "nobody to take from");
        if let Some(evens) = W::EVENS {
            assert!(evens.around < evens.every, "no time between");
        }
        assert!(
            moves || matches!(W::WOKEN, Woken::WhereItRan),
            "a task that stays where it was started is woken there"
        );
        assert!(
            !each || matches!(W::SAVED, Saved::PutBackByLeft),
            "the other forms are made for one queue"
        );
        Self {
            queues: [const {
                Queue {
                    lock: L::NEW,
                    tasks: List::NEW,
                    halted: M::Plain::ZERO,
                    length: M::Word::ZERO,
                    places: [const { Apart(L::NEW_PLACE) }; CPUS],
                }
            }; CPUS],
            cpus: [const {
                Cpu {
                    running: M::Plain::ZERO,
                    began: M::Plain::ZERO,
                    evened: M::Plain::ZERO,
                    chance: M::Plain::ZERO,
                    leaves: M::Plain::ZERO,
                    calls: M::Plain::ZERO,
                    sleepers: M::Plain::ZERO,
                    hands: List::NEW,
                    halted: Apart(M::Word::ZERO),
                }
            }; CPUS],
            tasks: [const {
                Task {
                    wakeups: M::Word::ZERO,
                    used: M::Word::ZERO,
                    entered: M::Word::ZERO,
                    links: Links::NEW,
                    waits: Links::NEW,
                    noted: M::Plain::ZERO,
                    until: M::Plain::ZERO,
                    later: M::Plain::ZERO,
                    timed: M::Word::ZERO,
                    last: M::Plain::ZERO,
                }
            }; TASKS],
            halted: Apart(M::Word::ZERO),
            turn: Apart(M::Word::ZERO),
            way: PhantomData,
        }
    };

    /// How long a turn is. Before that it is over at once.
    pub fn set_turn(&self, turn: Time) {
        self.turn.0.store(turn, Relaxed);
    }

    /// What the CPU with this number has to do with the tasks.
    ///
    /// # Safety
    /// The caller runs on this CPU, with interrupts off for as long as it uses what it gets, and uses
    /// one at a time. After `next` has returned something else than `Same`, `left` is the next call on
    /// this CPU, only `due` may come before it. The scheduler, and every list and lock that is used with
    /// it, stays where it is from the first call on.
    #[inline(always)]
    pub unsafe fn here(&self, cpu: usize) -> Here<'_, M, L, W, CPUS, TASKS> {
        Here {
            all: self,
            cpu,
            stays: PhantomData,
        }
    }

    /// For a report. Waits for no lock. A number that was claimed and not started counts as ready. If a CPU
    /// has stopped in the last steps of `left`, its task can be farther than this says.
    ///
    /// # Safety
    /// All other CPUs have stopped, wherever that was.
    pub unsafe fn place(&self, task: usize) -> Place {
        let of = &self.tasks[task];
        if of.used.load(Relaxed) == FREE {
            return Place::Free;
        }
        // SAFETY: nobody writes them, as the caller says.
        let runs = |cpu: &Cpu<M>| unsafe { cpu.running.read() == task + 1 };
        let leaves = |cpu: &Cpu<M>| {
            // SAFETY: as above.
            let leaves = unsafe { cpu.leaves.read() };
            leaves != 0 && leaves / KINDS == task
        };
        // First who runs it: at the end of `left` another CPU can have it already.
        if let Some(cpu) = self.cpus.iter().position(runs) {
            return Place::Runs(cpu);
        }
        if let Some(cpu) = self.cpus.iter().position(leaves) {
            return Place::Leaves(cpu);
        }
        if of.wakeups.load(Relaxed) == ASLEEP {
            Place::Sleeps
        } else {
            Place::Ready
        }
    }

    /// For a report. When this CPU compares its queue with the others again, at the earliest. If it has
    /// stopped in the middle of that, up to `2 * around` turns too early or too late.
    ///
    /// # Safety
    /// As for `place`.
    pub unsafe fn evens_at(&self, cpu: usize) -> Option<Time> {
        // SAFETY: nobody else uses what belongs to that CPU, as the caller says.
        unsafe { self.here(cpu) }.evens_at()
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
    const ONE: bool = matches!(W::QUEUES, Queues::One);
    /// Whether CPUs note in words without a lock that they have halted: who puts a task into one queue
    /// may have to call a CPU that looks at all of them.
    const IN_WORDS: bool = W::TAKES.is_some() || matches!(W::WOKEN, Woken::ToHalted);
    /// Whether somebody asks which tasks have been moved and have not run since.
    const MARKS: bool = matches!(W::EVENS, Some(Evens { again: false, .. }));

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

    /// The same, and if it is not free, the running task waits for the end of the other one. `false`:
    /// sleep, then call this again. Then the number is the caller's before anybody else can claim it.
    /// Only one task can wait for the end of another one.
    pub fn claim_at_the_end(&self, task: usize) -> bool {
        let used = &self.all.tasks[task].used;
        let me = AWAITED + self.running().expect("a task waits") * 2;
        let mut old = used.load(Relaxed);
        loop {
            let new = match old {
                FREE => USED,
                USED => me,
                _ if old == me | HANDED_OVER => USED,
                _ => {
                    assert!(old == me, "two tasks wait for the same end");
                    return false;
                }
            };
            // Acquire: the stack was left.
            match used.compare_exchange(old, new, Acquire, Relaxed) {
                Ok(_) => return new == USED,
                Err(newer) => old = newer,
            }
        }
    }

    /// Of a claimed number with which no task was started.
    pub fn give_back(&self, task: usize) -> Calls {
        self.set_free(task)
    }

    /// A task with a claimed number, ready from now on. It begins on the CPU `on` if there is a choice.
    pub fn start(&self, task: usize, on: usize) -> Calls {
        // Those that the last task with this number has not used.
        self.all.tasks[task].wakeups.store(0, Relaxed);
        // SAFETY: the number was claimed, and nobody else knows the task before it is in the queue.
        unsafe { self.all.tasks[task].last.write(on) };
        self.put(task, on)
    }

    pub fn next(&self, why: Why, now: Time) -> Next {
        let me = self.me();
        let old = self.running();
        let sleeps = matches!(why, Why::Sleeps | Why::SleepsUntil(_));
        if let Some(task) = old.filter(|_| sleeps) {
            if self.uses_wakeup(task) {
                return Next::Same;
            }
            if let Why::SleepsUntil(until) = why {
                self.sleeps_until(task, until);
            }
        }
        if let (Why::Ends, Some(task)) = (why, old) {
            // Otherwise it is the next task with this number that gets into trouble.
            self.is_in_no_list_of_times(task, Relaxed);
            // SAFETY: others write it only while the task is in a list, and then it is not allowed to end.
            waits_for_nothing(task, unsafe { self.noted(task) });
        }
        let then = match why {
            Why::Ends => SET_FREE,
            _ if sleeps => PUT_TO_SLEEP,
            _ => PUT_BACK,
        };
        let next = match W::SAVED {
            Saved::PutBackByLeft => self.take(why, now),
            _ => self.change(old, then),
        };
        if let (Saved::NotLookedAt, Why::Ends, Some(task)) = (W::SAVED, why, old) {
            let calls = self.set_free(task);
            // SAFETY: only this CPU uses it.
            unsafe { me.calls.write(Calls(me.calls.read()).and(calls).0) };
        }
        // SAFETY: only this CPU uses what belongs to it. The task that was taken out of the queue is its
        // own too.
        unsafe {
            me.began.write(now);
            match next {
                // None, or only the old one.
                None if matches!(why, Why::Idle) => return Next::Same,
                // In two steps somebody else may have taken the old one meanwhile.
                None if matches!(why, Why::GivesUp)
                    && !matches!(W::SAVED, Saved::WaitedForInTwoSteps) =>
                {
                    return Next::Same;
                }
                _ if next.is_some() && next == old => return Next::Same,
                _ => {}
            }
            me.running.write(next.map_or(NOBODY, |task| task + 1));
            if let Some(task) = next {
                self.all.tasks[task].last.write(self.cpu);
                if W::SHOWS_RUNNING && matches!(W::SAVED, Saved::PutBackByLeft) {
                    self.all.tasks[task].entered.store(1, Relaxed);
                }
            }
            if let Some(task) = old {
                me.leaves.write(task * KINDS + then);
            }
        }
        next.map_or(Next::Nothing, Next::Run)
    }

    /// The registers of the task that ran before are saved, and this CPU is on another stack.
    pub fn left(&self) -> Calls {
        let me = self.me();
        // SAFETY: only this CPU uses what belongs to it.
        let (leaves, kept) = unsafe {
            let kept = Calls(me.calls.read());
            if !kept.is_empty() {
                me.calls.write(0);
            }
            (me.leaves.read(), kept)
        };
        if leaves == 0 {
            return kept;
        }
        let (task, then) = (leaves / KINDS, leaves % KINDS);
        let calls = if matches!(W::SAVED, Saved::PutBackByLeft) {
            if W::SHOWS_RUNNING {
                self.all.tasks[task].entered.store(0, Relaxed);
            }
            match then {
                SET_FREE => self.set_free(task),
                PUT_TO_SLEEP if self.falls_asleep(task) => Calls::NOBODY,
                _ => self.put(task, self.cpu),
            }
        } else {
            // Everything else was done by `change`.
            if matches!(W::SAVED, Saved::LockHeld) {
                self.unlock(self.queue());
            }
            // Release: the registers are saved.
            self.all.tasks[task].entered.store(0, Release);
            if then == SET_FREE && !matches!(W::SAVED, Saved::NotLookedAt) {
                self.set_free(task)
            } else {
                Calls::NOBODY
            }
        };
        // Last, so that `place` finds the task as long as this CPU waits for a lock above.
        // SAFETY: as above.
        unsafe { me.leaves.write(0) };
        kept.and(calls)
    }

    /// One wakeup for this task. If it sleeps, it is ready now. Otherwise the wakeup counts the next
    /// time it is about to sleep.
    pub fn wake(&self, task: usize) -> Calls {
        // Release: what the waker did before is seen by the task. Acquire: its registers are saved.
        if self.all.tasks[task].wakeups.fetch_add(1, AcqRel) != ASLEEP {
            return Calls::NOBODY;
        }
        if matches!(W::WOKEN, Woken::WhereItIsWoken) {
            return self.put(task, self.cpu);
        }
        // SAFETY: whoever makes a task ready is the only one who uses it until it is in the queue.
        let last = unsafe { self.all.tasks[task].last.read() };
        if matches!(W::WOKEN, Woken::ToHalted) {
            if W::TAKES.is_some() {
                // Only looks. `put` takes the note away, when the task is in the queue. Otherwise that CPU
                // can look in between, find another task, and go on with that one, while the one that had
                // to get the other task finds nothing and halts.
                let mut all = [last, self.cpu].into_iter().chain(0..CPUS);
                return self.put(task, all.find(|cpu| self.has_halted(*cpu)).unwrap_or(last));
            }
            // Nobody else takes it from there. So this CPU is called in any case, and whoever wakes another
            // task meanwhile has to find another one.
            if let Some(cpu) = self.claim_halted([last, self.cpu], |_| true) {
                self.insert(task, cpu);
                return self.message(cpu);
            }
        }
        self.put(task, last)
    }

    /// The last look before the CPU halts. If it is true, no task was ready that it could run, and who
    /// puts one into a queue from now on calls this CPU or another one that has halted.
    pub fn about_to_halt(&self) -> bool {
        match W::NOTED {
            Noted::BeforeLastLook if Self::IN_WORDS => {
                self.note_halted();
                // Who puts a task in writes the length and then looks at this note, with a fence between
                // them too. So at least one of the two sees what the other one has written.
                M::fence(SeqCst);
                let empty = self.looks_empty();
                if !empty {
                    self.note_awake();
                }
                empty
            }
            Noted::BeforeLastLook => self.locked(self.queue(), |queue| {
                // SAFETY: behind the lock.
                unsafe {
                    let empty = queue.tasks.is_empty();
                    if empty {
                        let timed = Self::ONE && self.me().sleepers.read() != NOBODY;
                        let note = self.bit() * if timed { 1 + TIMED } else { 1 };
                        queue.halted.write(queue.halted.read() | note);
                    }
                    empty
                }
            }),
            Noted::AfterLastLook if Self::IN_WORDS => {
                let empty = self.looks_empty();
                if empty {
                    self.note_halted();
                    M::fence(SeqCst);
                }
                empty
            }
            Noted::AfterLastLook => {
                // SAFETY: behind the lock.
                let empty = self.locked(self.queue(), |queue| unsafe { queue.tasks.is_empty() });
                if empty {
                    // SAFETY: as above.
                    self.locked(self.queue(), |queue| unsafe {
                        queue.halted.write(queue.halted.read() | self.bit());
                    });
                }
                empty
            }
        }
    }

    /// After `about_to_halt`, with one queue only: whether so many CPUs have halted and none of them waits
    /// for a time. Then no task becomes ready any more, unless an interrupt from outside wakes one.
    pub fn only_waits(&self, cpus: usize) -> bool {
        assert!(Self::ONE, "the notes of all CPUs are behind one lock");
        self.locked(self.queue(), |queue| {
            // SAFETY: behind the lock.
            let halted = unsafe { queue.halted.read() };
            halted < TIMED && halted.count_ones() as usize == cpus
        })
    }

    /// Whether a task is ready now that this CPU could run, be it only after it has compared the queues.
    /// For looking at a CPU from another one.
    pub fn is_ready_for(&self, cpu: usize) -> bool {
        if Self::ONE {
            // SAFETY: behind the lock.
            return self.locked(self.queue(), |queue| unsafe { !queue.tasks.is_empty() });
        }
        let any = |cpu: usize| self.all.queues[cpu].length.load(Relaxed) != 0;
        if W::TAKES.is_some() || W::EVENS.is_some() {
            (0..CPUS).any(any)
        } else {
            any(cpu)
        }
    }

    /// Whether this CPU is noted as halted, so that it is called when there is a task for it. For looking at a
    /// CPU from another one: it changes nothing, and nothing in the library asks it. Where the notes are in a
    /// queue, it waits for the lock of that.
    ///
    /// While others go on, the answer holds only for a moment. A CPU is noted already before its last look,
    /// and the note is taken away before the message is sent. So one that is not noted and stays halted has
    /// not got its message.
    pub fn is_noted_halted(&self, cpu: usize) -> bool {
        if Self::IN_WORDS {
            return self.has_halted(cpu);
        }
        let queue = &self.all.queues[if Self::ONE { 0 } else { cpu }];
        // SAFETY: behind the lock.
        self.locked(queue, |queue| unsafe {
            queue.halted.read() >> cpu & 1 != 0
        })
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
        let compares = if self.running().is_some() {
            Some(self.turns_after(began, 1))
        } else if W::TAKES.is_none() {
            self.evens_at()
        } else {
            None
        };
        [compares, wakes].into_iter().flatten().min()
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
                // Release: whoever finds it can use `later`.
                task.timed.store(0, Release);
                first
            };
            calls = calls.and(self.wake(task));
        }
        // SAFETY: only this CPU uses it.
        let began = unsafe { me.began.read() };
        Timer {
            calls,
            over: self.running().is_some() && self.turns_after(began, 1) <= now,
        }
    }

    pub(crate) fn cpu(&self) -> usize {
        self.cpu
    }

    /// The links of a task for lists of those who wait.
    pub(crate) fn waits(&self, task: usize) -> &Links<M> {
        &self.all.tasks[task].waits
    }

    /// Whether a task is in a list of those who wait, as `waiters` writes it down.
    ///
    /// # Safety
    /// This CPU holds the lock of the only list in which the task can be.
    pub(crate) unsafe fn noted(&self, task: usize) -> usize {
        // SAFETY: the caller sees to it.
        unsafe { self.all.tasks[task].noted.read() }
    }

    /// # Safety
    /// As above.
    pub(crate) unsafe fn note(&self, task: usize, noted: usize) {
        // SAFETY: the caller sees to it.
        unsafe { self.all.tasks[task].noted.write(noted) };
    }

    pub(crate) fn is_on_a_cpu(&self, task: usize) -> bool {
        assert!(W::SHOWS_RUNNING, "nobody notes it");
        self.all.tasks[task].entered.load(Relaxed) != 0
    }

    fn me(&self) -> &Cpu<M> {
        &self.all.cpus[self.cpu]
    }

    /// The one that this CPU takes its tasks from.
    fn queue(&self) -> &Queue<M, L, CPUS> {
        &self.all.queues[if Self::ONE { 0 } else { self.cpu }]
    }

    fn links(&self, task: usize) -> &Links<M> {
        &self.all.tasks[task].links
    }

    fn bit(&self) -> usize {
        1 << self.cpu
    }

    fn turns_after(&self, time: Time, turns: usize) -> Time {
        let turn = self.all.turn.0.load(Relaxed);
        time.saturating_add(turn.saturating_mul(turns))
    }

    /// When this CPU compares its queue with the others again.
    fn evens_at(&self) -> Option<Time> {
        let evens = W::EVENS?;
        // SAFETY: only this CPU uses it.
        let evened = unsafe { self.me().evened.read() };
        Some(self.turns_after(evened, self.turns_between(evens)))
    }

    fn turns_between(&self, evens: Evens) -> usize {
        if evens.around == 0 {
            return evens.every;
        }
        // SAFETY: as above.
        match unsafe { self.me().chance.read() } {
            0 => evens.every,
            state => {
                let by_chance = (state.wrapping_mul(MIXES) >> 32) % (2 * evens.around + 1);
                evens.every - evens.around + by_chance
            }
        }
    }

    /// The next state of the generator of this CPU, a xorshift. Each CPU begins with another one.
    fn draw(&self, now: Time) {
        let chance = &self.me().chance;
        // SAFETY: only this CPU uses it.
        unsafe {
            let mut state = match chance.read() {
                // Not the same for two CPUs, and not the same after each start of the machine.
                0 => (self.cpu + 1).wrapping_mul(MIXES) ^ now,
                state => state,
            };
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            chance.write(state);
        }
    }

    /// A message for this CPU, unless it is the own one: that looks again anyway.
    fn message(&self, cpu: usize) -> Calls {
        if cpu == self.cpu {
            Calls::NOBODY
        } else {
            Calls::one(cpu)
        }
    }

    fn lock(&self, queue: &Queue<M, L, CPUS>) {
        let Apart(place) = &queue.places[self.cpu];
        // SAFETY: the place belongs to this CPU, interrupts are off, and the scheduler stays where it is.
        unsafe { queue.lock.lock(place) };
    }

    fn unlock(&self, queue: &Queue<M, L, CPUS>) {
        let Apart(place) = &queue.places[self.cpu];
        // SAFETY: as above, and this CPU has taken the lock.
        unsafe { queue.lock.unlock(place) };
    }

    #[inline]
    fn locked<R>(
        &self,
        queue: &Queue<M, L, CPUS>,
        work: impl FnOnce(&Queue<M, L, CPUS>) -> R,
    ) -> R {
        self.lock(queue);
        let result = work(queue);
        self.unlock(queue);
        result
    }

    /// The next one for this CPU, out of its queue or that of another one.
    fn take(&self, why: Why, now: Time) -> Option<usize> {
        // Whoever puts one in from now on calls this CPU, or it looks once more before it halts.
        if matches!(why, Why::Idle) && Self::IN_WORDS {
            self.note_awake();
        }
        if let Some(evens) = W::EVENS
            && self.evens_at().is_some_and(|time| time <= now)
        {
            // SAFETY: only this CPU uses it.
            unsafe { self.me().evened.write(now) };
            if evens.around > 0 {
                self.draw(now);
            }
            let first = self.even_out(evens, why);
            if first.is_some() {
                return first;
            }
        }
        let own = self.take_own(matches!(why, Why::Idle));
        match W::TAKES {
            // Who gives up still has something to do: itself.
            Some(takes) if own.is_none() && !matches!(why, Why::GivesUp) => self.take_other(takes),
            _ => own,
        }
    }

    fn take_own(&self, was_idle: bool) -> Option<usize> {
        let queue = self.queue();
        if !Self::ONE && (Self::IN_WORDS || !was_idle) && queue.length.load(Relaxed) == 0 {
            return None;
        }
        self.locked(queue, |queue| {
            // SAFETY: behind the lock.
            unsafe {
                if !Self::IN_WORDS {
                    self.awake_in(queue);
                }
                let task = queue.tasks.take_first(|task| self.links(task))?;
                self.shorter(queue, 1);
                Some(task)
            }
        })
    }

    /// # Safety
    /// This CPU holds the lock of the queue.
    unsafe fn awake_in(&self, queue: &Queue<M, L, CPUS>) {
        // SAFETY: the caller sees to it.
        unsafe {
            let halted = queue.halted.read();
            if halted & self.bit() != 0 {
                queue.halted.write(halted & !(self.bit() * (1 + TIMED)));
            }
        }
    }

    /// Called behind the lock, after tasks were taken out.
    fn shorter(&self, queue: &Queue<M, L, CPUS>, by: usize) {
        if !Self::ONE {
            queue.length.store(queue.length.load(Relaxed) - by, Relaxed);
        }
    }

    /// Takes from the queues of others until one has something. At most as many tries as there are
    /// others: who finds nothing looks again before it halts.
    fn take_other(&self, takes: Takes) -> Option<usize> {
        for step in 1..CPUS {
            let from = match takes.from {
                From::Next => (self.cpu + step) % CPUS,
                From::Longest => self.longest()?,
            };
            if self.all.queues[from].length.load(Relaxed) == 0 {
                continue;
            }
            let many = |length: usize| match takes.many {
                Many::One => length.min(1),
                Many::Half => length.div_ceil(2),
            };
            if self.take_into_hands(from, many, takes.which, true) == 0 {
                continue;
            }
            // SAFETY: only this CPU uses it.
            let first = unsafe { self.me().hands.take_first(|task| self.links(task)) };
            if matches!(takes.many, Many::Half) {
                self.put_down(false);
            }
            return first;
        }
        None
    }

    /// Of the others. `None` if all are empty.
    fn longest(&self) -> Option<usize> {
        let length = |cpu: &usize| self.all.queues[*cpu].length.load(Relaxed);
        // The next ones first, so that not all take from the same one.
        let others = (1..CPUS).map(|step| (self.cpu + step) % CPUS);
        let (length, cpu) =
            others
                .map(|cpu| (length(&cpu), cpu))
                .fold((0, self.cpu), |longest, other| {
                    if other.0 > longest.0 { other } else { longest }
                });
        (length > 0).then_some(cpu)
    }

    /// Returns the next one for this CPU if it has got any.
    fn even_out(&self, evens: Evens, why: Why) -> Option<usize> {
        let from = self.longest()?;
        // Each of the others has one more that it runs, and this one too if its task only gives up.
        let own = self.queue().length.load(Relaxed);
        let many = |length: usize| {
            let more = (length + usize::from(!matches!(why, Why::GivesUp))).saturating_sub(own);
            if more >= evens.from {
                (more / 2).max(1).min(length)
            } else {
                0
            }
        };
        let has_nothing = own == 0 && !matches!(why, Why::GivesUp);
        if self.take_into_hands(from, many, Which::Oldest, evens.again || has_nothing) == 0 {
            return None;
        }
        self.put_down(true)
    }

    /// Takes `many` of so many out of the queue of another CPU, and returns how many it got. They keep
    /// their order. If not `again`, those that were moved before and have not run since stay there.
    fn take_into_hands(
        &self,
        from: usize,
        many: impl FnOnce(usize) -> usize,
        which: Which,
        again: bool,
    ) -> usize {
        let hands = &self.me().hands;
        if matches!(W::HELD, Held::OwnFirst) {
            self.lock(self.queue());
        }
        let taken = self.locked(&self.all.queues[from], |queue| {
            let many = many(queue.length.load(Relaxed));
            let links = |task| self.links(task);
            let mut taken = 0;
            while taken < many {
                // SAFETY: behind the lock, and only this CPU uses its hands.
                unsafe {
                    let last = |task: usize| &self.all.tasks[task].last;
                    let task = match which {
                        _ if !again => queue
                            .tasks
                            .take_if(links, |task| last(task).read() & MOVED == 0),
                        Which::Oldest => queue.tasks.take_first(links),
                        Which::Newest => queue.tasks.take_last(links),
                    };
                    let Some(task) = task else {
                        break;
                    };
                    if Self::MARKS {
                        last(task).write(last(task).read() | MOVED);
                    }
                    match which {
                        Which::Oldest => hands.append(links, task),
                        Which::Newest => hands.prepend(links, task),
                    }
                }
                taken += 1;
            }
            if taken > 0 {
                self.shorter(queue, taken);
            }
            taken
        });
        if matches!(W::HELD, Held::OwnFirst) {
            self.unlock(self.queue());
        }
        taken
    }

    /// What is in the hands goes into the own queue. If `takes`, the first one comes out of it in the same
    /// step.
    ///
    /// Meanwhile others may have seen these tasks nowhere, and halted. They are called in `left`, so this
    /// is used only if this CPU has got a task and switches.
    fn put_down(&self, takes: bool) -> Option<usize> {
        let me = self.me();
        let links = |task| self.links(task);
        let mut count = 0;
        // SAFETY: only this CPU uses what belongs to it.
        if unsafe { me.hands.is_empty() } {
            return None;
        }
        let first = self.locked(self.queue(), |queue| {
            // SAFETY: as above, and the queue behind the lock.
            unsafe {
                if !Self::IN_WORDS {
                    self.awake_in(queue);
                }
                while let Some(task) = me.hands.take_first(links) {
                    queue.tasks.append(links, task);
                    count += 1;
                }
                let first = if takes {
                    queue.tasks.take_first(links)
                } else {
                    None
                };
                count -= usize::from(first.is_some());
                let length = queue.length.load(Relaxed);
                queue.length.store(length + count, Relaxed);
                first
            }
        });
        let mut calls = Calls::NOBODY;
        if count > 0 && Self::IN_WORDS {
            // As in `put`.
            M::fence(SeqCst);
        }
        for _ in 0..count {
            calls = calls.and(self.call_halted());
        }
        // SAFETY: as above.
        unsafe { me.calls.write(calls.0) };
        first
    }

    /// The task is ready, and nobody runs on its stack any more.
    fn put(&self, task: usize, on: usize) -> Calls {
        if Self::ONE {
            // SAFETY: behind the lock. Until it is in the queue, the task is used only by whoever makes
            // it ready.
            return self.locked(self.queue(), |queue| unsafe {
                queue.tasks.append(|task| self.links(task), task);
                self.call_from(queue, self.all.tasks[task].last.read())
            });
        }
        if self.insert(task, on) {
            return self.message(on);
        }
        if !Self::IN_WORDS {
            return Calls::NOBODY;
        }
        // Between the new length and the look at who has halted. See `about_to_halt`.
        M::fence(SeqCst);
        if W::TAKES.is_some() {
            return match self.claim_halted([on, self.cpu], |_| true) {
                Some(cpu) => self.message(cpu),
                None => Calls::NOBODY,
            };
        }
        match self.claim_halted([on, on], |cpu| cpu == on) {
            Some(cpu) => self.message(cpu),
            None => Calls::NOBODY,
        }
    }

    /// With a queue for each CPU. Returns whether this one has to be called, if that is noted in the queue.
    fn insert(&self, task: usize, on: usize) -> bool {
        self.locked(&self.all.queues[on], |queue| {
            // SAFETY: as in `put`.
            unsafe {
                queue.tasks.append(|task| self.links(task), task);
                queue.length.store(queue.length.load(Relaxed) + 1, Relaxed);
                if Self::IN_WORDS {
                    return false;
                }
                let halted = queue.halted.read() != 0;
                if halted {
                    queue.halted.write(0);
                }
                halted
            }
        })
    }

    /// One of the CPUs that wait for a message about this queue, and it does not wait any more.
    ///
    /// # Safety
    /// This CPU holds the lock of the queue.
    unsafe fn call_from(&self, queue: &Queue<M, L, CPUS>, last: usize) -> Calls {
        // SAFETY: the caller sees to it.
        unsafe {
            let halted = queue.halted.read();
            if halted == 0 {
                return Calls::NOBODY;
            }
            // This one was halted until an interrupt came, and looks again after it.
            let cpu = [self.cpu, last]
                .into_iter()
                .find(|cpu| halted >> cpu & 1 != 0)
                .unwrap_or(halted.trailing_zeros() as usize);
            queue.halted.write(halted & !((1 + TIMED) << cpu));
            self.message(cpu)
        }
    }

    fn call_halted(&self) -> Calls {
        if W::TAKES.is_none() {
            return Calls::NOBODY;
        }
        match self.claim_halted([self.cpu, self.cpu], |_| true) {
            Some(cpu) => self.message(cpu),
            None => Calls::NOBODY,
        }
    }

    fn note_halted(&self) {
        match W::HALTED {
            Halted::EachAsked => self.me().halted.0.store(1, Relaxed),
            Halted::OneWord => {
                let before = self.all.halted.0.fetch_add(self.bit(), Relaxed);
                assert!(
                    before & self.bit() == 0,
                    "CPU {} halts twice without `next`, the sum is the bit of the next CPU",
                    self.cpu
                );
            }
        }
    }

    /// Nothing if somebody has called it already.
    fn note_awake(&self) {
        match W::HALTED {
            Halted::EachAsked => {
                let halted = &self.me().halted.0;
                if halted.load(Relaxed) != 0 {
                    halted.store(0, Relaxed);
                }
            }
            Halted::OneWord => {
                self.claim_one(self.cpu);
            }
        }
    }

    /// Finds a CPU that has halted, these two first, and takes its note away, so that nobody else calls
    /// it for another task.
    fn claim_halted(&self, first: [usize; 2], wanted: impl Fn(usize) -> bool) -> Option<usize> {
        let all = match W::HALTED {
            Halted::EachAsked => usize::MAX,
            Halted::OneWord => self.all.halted.0.load(Relaxed),
        };
        if all == 0 {
            return None;
        }
        first
            .into_iter()
            .chain(0..CPUS)
            .find(|cpu| wanted(*cpu) && all >> cpu & 1 != 0 && self.claim_one(*cpu))
    }

    fn has_halted(&self, cpu: usize) -> bool {
        match W::HALTED {
            Halted::EachAsked => self.all.cpus[cpu].halted.0.load(Relaxed) != 0,
            Halted::OneWord => self.all.halted.0.load(Relaxed) >> cpu & 1 != 0,
        }
    }

    /// Whether this CPU had halted, and nobody else has called it.
    fn claim_one(&self, cpu: usize) -> bool {
        match W::HALTED {
            Halted::EachAsked => {
                let halted = &self.all.cpus[cpu].halted.0;
                halted.load(Relaxed) != 0 && halted.compare_exchange(1, 0, Relaxed, Relaxed).is_ok()
            }
            Halted::OneWord => {
                let halted = &self.all.halted.0;
                let mut old = halted.load(Relaxed);
                while old >> cpu & 1 != 0 {
                    match halted.compare_exchange(old, old & !(1 << cpu), Relaxed, Relaxed) {
                        Ok(_) => return true,
                        Err(newer) => old = newer,
                    }
                }
                false
            }
        }
    }

    /// Whether there is nothing that this CPU could run.
    fn looks_empty(&self) -> bool {
        let empty = |cpu: usize| self.all.queues[cpu].length.load(Relaxed) == 0;
        if W::TAKES.is_some() {
            (0..CPUS).all(empty)
        } else {
            empty(self.cpu)
        }
    }

    /// The forms in which the old task is in the queue before it was left: it goes in and the next one
    /// comes out in one step. What `put` would return is kept for `left`.
    fn change(&self, old: Option<usize>, then: usize) -> Option<usize> {
        let queue = self.queue();
        self.lock(queue);
        // Behind the lock. With `LockHeld` who wakes it from now on waits there until it was left.
        let back = old.filter(|task| match then {
            PUT_BACK => true,
            PUT_TO_SLEEP => !self.falls_asleep(*task),
            _ => false,
        });
        let links = |task| self.links(task);
        // SAFETY: behind the lock, and only this CPU uses what belongs to it.
        let next = unsafe {
            self.awake_in(queue);
            if let Some(task) = back {
                queue.tasks.append(links, task);
                if matches!(W::SAVED, Saved::WaitedForInTwoSteps) {
                    self.unlock(queue);
                    self.lock(queue);
                }
            }
            let next = match W::SAVED {
                Saved::PassedOver if old.is_some() => queue.tasks.take_if(links, |task| {
                    // Acquire: the registers are saved.
                    Some(task) == old || self.all.tasks[task].entered.load(Acquire) == 0
                }),
                _ => queue.tasks.take_first(links),
            };
            let calls = if back.is_some() && next != old {
                self.call_from(queue, self.cpu)
            } else {
                Calls::NOBODY
            };
            self.me().calls.write(calls.0);
            next
        };
        if !matches!(W::SAVED, Saved::LockHeld) || old.is_none() || next == old {
            self.unlock(queue);
        }
        if let Some(task) = next.filter(|task| Some(*task) != old) {
            let entered = &self.all.tasks[task].entered;
            // For a CPU that was here before this one, so never in a circle.
            let waits = match W::SAVED {
                Saved::PassedOver => old.is_none(),
                Saved::WaitedFor | Saved::WaitedForInTwoSteps => true,
                _ => false,
            };
            if waits {
                while entered.load(Acquire) != 0 {
                    M::pause();
                }
            }
            if !matches!(W::SAVED, Saved::LockHeld) {
                entered.store(1, Relaxed);
            }
        }
        next
    }

    /// Whether the task sleeps now. If not, a wakeup has come and is used.
    fn falls_asleep(&self, task: usize) -> bool {
        // Release: the registers are saved. Acquire: what was done before a wakeup that has come.
        self.all.tasks[task].wakeups.fetch_add(ASLEEP, AcqRel) == 0
    }

    /// Nobody is on the stack any more. If a task waits for that, the number is its own now.
    fn set_free(&self, task: usize) -> Calls {
        let used = &self.all.tasks[task].used;
        let Err(waits) = used.compare_exchange(USED, FREE, Release, Relaxed) else {
            return Calls::NOBODY;
        };
        assert!(waits >= AWAITED, "task {task} ends twice");
        // The one that waits writes nothing before it is handed over.
        used.store(waits | HANDED_OVER, Release);
        self.wake((waits - AWAITED) / 2)
    }

    /// Whether a wakeup was there. Nobody but the task itself makes them fewer.
    fn uses_wakeup(&self, task: usize) -> bool {
        let wakeups = &self.all.tasks[task].wakeups;
        // Not a read and a write: a wakeup in between would be lost.
        wakeups.load(Relaxed) != 0 && wakeups.fetch_add(ASLEEP, Acquire) != 0
    }

    fn is_in_no_list_of_times(&self, task: usize, order: Ordering) {
        assert!(
            self.all.tasks[task].timed.load(order) == 0,
            "task {task} is still in a list of times, somebody else has woken it"
        );
    }

    fn sleeps_until(&self, task: usize, until: Time) {
        // Acquire: `later` is free again.
        self.is_in_no_list_of_times(task, Acquire);
        self.all.tasks[task].timed.store(1, Relaxed);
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
