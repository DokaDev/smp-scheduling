// SPDX-License-Identifier: GPL-2.0-or-later
//! A few CPUs that run tasks as a kernel would, without one.
//!
//! What a task does is a list of steps. Its registers are one plain word, the number of the next step:
//! written when a CPU leaves the task and read when one goes on with it. Two CPUs on one stack are two
//! accesses to this word that nothing orders. A CPU without work waits for a message, and if it gets
//! none the search finds that nobody can go on.
//!
//! Left out: interrupts on a CPU that runs a task (one that has halted has its timer), the switch itself
//! with its registers and stacks, and the locks of the kernel, see `L`.

use std::mem;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};

use smp_locks::Lock;
use smp_locks::memory::{Memory, Plain, Word};
use smp_scheduling::sleeping::{Count, SleepingLock, handed};
use smp_scheduling::waiters::Waiters;
use smp_scheduling::way::Way;
use smp_scheduling::{Calls, Here, Next, Scheduler, Time, Why};

use crate::flows::{Alone, Case, Explored, Shared};

/// The locks were tried in all orders in smp-locks. This one is only for here: whoever comes too late
/// writes nothing, which leaves the fewest states.
pub struct L(Shared);

impl Lock<Explored> for L {
    const NEW: Self = Self(Shared::ZERO);
    type Place = ();
    const NEW_PLACE: () = ();

    unsafe fn lock(&self, (): &()) {
        while self.0.compare_exchange(0, 1, Acquire, Relaxed).is_err() {
            Explored::pause();
        }
    }

    unsafe fn unlock(&self, (): &()) {
        self.0.store(0, Release);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    GiveUp,
    /// Until a wakeup.
    Sleep,
    SleepUntil(Time),
    Wake(usize),
    /// Writes and reads something that only the wakeup hands on.
    Give,
    Get,
    /// Waits in a loop until this task has ended and its stack is free, and starts it once more.
    StartAgain(usize),
    /// The same, but sleeps until then.
    StartAfterTheEnd(usize),
    /// Sleeps until then, and does not want the number.
    WaitForTheEnd(usize),
    /// Waits in a loop until the number of this task is free, and takes it, but starts nothing.
    Claim(usize),
    GiveNumberBack(usize),
    Take(After),
    GiveBack(After),
    /// Asks for the lock once. If somebody has it, it sleeps until it is woken, and does not ask again.
    TakeOnce(After),
    /// Keeps the CPU until it has the lock, and takes it before those who wait.
    LoopUntilFree(After),
    /// Notes in the list that it waits, and does not look.
    Note,
    /// Has the lock and looks whether something was given. If not, it notes that it waits, gives the lock
    /// back and sleeps. Otherwise it gives it back.
    NoteUnlessGiven(After),
    LeaveList,
    WakeFirst,
    /// Looks in a loop as long as the holder runs, then `Take(Free)`.
    LoopThenTake,
    /// Adds 1 to a plain word, a read and a write.
    Add,
    TakeOne,
    GiveOne,
    /// What tasks wait for is there from now on. Without a wakeup, and with one for each in the list.
    Set,
    SetAndWakeAll,
    /// Keeps the CPU until so many have done `Set`.
    LoopUntil(usize),
    /// Four ways to wait for it. Afterwards it has to be there.
    Wait(How),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum How {
    /// Looks, sleeps, looks again. Somebody knows which task to wake.
    Counted,
    /// Notes in the list that it waits, looks again, sleeps.
    NoteThenLook,
    /// Both behind the lock of the list.
    AtOnce,
    /// Looks, notes that it waits, sleeps.
    LookThenNote,
}

/// What becomes of a sleeping lock that is given back.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum After {
    Free,
    HandedOver,
    HandedOverAfterOne,
}

/// What a task does after a step.
enum Then {
    GoesOn,
    Leaves(Why),
    /// Sleeps, and does the same step once more.
    Repeats,
}

pub type Steps = &'static [Step];

pub struct Machine<W: Way, const CPUS: usize, const TASKS: usize> {
    steps: [Steps; TASKS],
    scheduler: Scheduler<Explored, L, W, CPUS, TASKS>,
    waiters: Waiters<Explored, L, CPUS>,
    free: SleepingLock<Explored, L, CPUS, { handed::NEVER }>,
    handed: SleepingLock<Explored, L, CPUS, { handed::ALWAYS }>,
    after_one: SleepingLock<Explored, L, CPUS, { handed::AFTER_ONE }>,
    added: Alone,
    count: Count<Explored, L, CPUS>,
    there: Shared,
    given: Alone,
    registers: [Alone; TASKS],
    messages: [Shared; CPUS],
    ended: Shared,
    /// The task that CPU 0 runs at the start.
    begins: Option<usize>,
    /// Whether time stands still: a CPU that halts waits for a message although its timer is set.
    still: bool,
    /// How many others have halted then.
    halted: usize,
    /// Whether all tasks end, or wait for good and somebody notices that. `None`: nobody looks.
    ends: Option<bool>,
    noticed: Shared,
}

impl<W: Way, const CPUS: usize, const TASKS: usize> Machine<W, CPUS, TASKS> {
    /// All begin on CPU 0, task 0 is the first in the queue.
    pub fn new(steps: [Steps; TASKS]) -> Self {
        Self::started(steps, |_| 0)
    }

    /// `on` says on which CPU a task begins.
    pub fn started(steps: [Steps; TASKS], on: fn(usize) -> usize) -> Self {
        let machine = Self {
            steps,
            scheduler: Scheduler::NEW,
            waiters: Waiters::NEW,
            free: SleepingLock::NEW,
            handed: SleepingLock::NEW,
            after_one: SleepingLock::NEW,
            added: Alone::ZERO,
            count: Count::NEW,
            there: Shared::ZERO,
            given: Alone::ZERO,
            registers: [const { Alone::ZERO }; TASKS],
            messages: [const { Shared::ZERO }; CPUS],
            ended: Shared::ZERO,
            begins: None,
            still: false,
            halted: 0,
            ends: None,
            noticed: Shared::ZERO,
        };
        // SAFETY: no CPU runs yet, and the lock keeps no address.
        let here = unsafe { machine.scheduler.here(0) };
        for task in 0..TASKS {
            assert!(here.claim(task));
            assert!(
                here.start(task, on(task)).is_empty(),
                "nobody has halted yet"
            );
        }
        machine
    }

    /// Begins later, so that there are fewer orders: the first `sleepers` tasks have done their first
    /// step, which is `Sleep`, CPU 0 is on the stack of the next task, which is the last one, and so many
    /// of the other CPUs have halted. The rest is about to.
    pub fn begun(steps: [Steps; TASKS], halted: usize) -> Self {
        let sleepers = TASKS - 1;
        let machine = Self {
            begins: Some(sleepers),
            halted,
            ..Self::new(steps)
        };
        // SAFETY: as above, and one after the other.
        let here = |cpu| unsafe { machine.scheduler.here(cpu) };
        let next = |why| {
            let mut next = here(0).next(why, 0);
            assert!(here(0).left().is_empty());
            if next == Next::Nothing {
                next = here(0).next(Why::Idle, 0);
                assert!(here(0).left().is_empty());
            }
            next
        };
        assert_eq!(next(Why::Idle), Next::Run(0));
        for task in 0..sleepers {
            assert_eq!(steps[task][0], Step::Sleep);
            // SAFETY: as above.
            unsafe { machine.registers[task].write(1) };
            assert_eq!(next(Why::Sleeps), Next::Run(task + 1));
        }
        for cpu in 1..=halted {
            assert!(here(cpu).about_to_halt());
        }
        machine
    }

    /// Begins later too: all tasks but the last one have done or tried their first step, which is to take
    /// this lock. So the first one has it and is ready, the others sleep for it, and CPU 0 is on the stack of
    /// the last one.
    pub fn waited_for(steps: [Steps; TASKS], after: After) -> Self {
        let machine = Self {
            begins: Some(TASKS - 1),
            ..Self::new(steps)
        };
        // SAFETY: as above.
        let here = unsafe { machine.scheduler.here(0) };
        let mut why = Why::Idle;
        for (task, steps) in steps.iter().enumerate() {
            assert_eq!(here.next(why, 0), Next::Run(task));
            assert!(here.left().is_empty());
            if task < TASKS - 1 {
                assert_eq!(steps[0], Step::Take(after));
                assert_eq!(machine.take(&here, after), task == 0);
                // SAFETY: as above.
                unsafe { machine.registers[task].write(usize::from(task == 0)) };
            }
            why = if task == 0 { Why::GivesUp } else { Why::Sleeps };
        }
        machine
    }

    /// Time stands still. Otherwise a CPU that has set a timer goes on without a message, and one that is
    /// missing is not noticed. Turns have a length here, so nobody compares its queue with others either.
    pub fn still(self) -> Self {
        self.scheduler.set_turn(1);
        Self {
            still: true,
            ..self
        }
    }

    /// Every CPU that halts looks whether all only wait.
    pub fn watched(steps: [Steps; TASKS], ends: bool) -> Self {
        Self {
            ends: Some(ends),
            ..Self::new(steps)
        }
    }

    fn send(&self, calls: Calls) {
        for cpu in calls {
            self.call(cpu);
        }
    }

    /// An exchange and not a write: by the rules of the language a write could take its place before the
    /// one that has used up an earlier message, and would be lost. An interrupt is not.
    fn call(&self, cpu: usize) {
        self.messages[cpu].swap(1, Release);
    }

    /// Returns what time it is afterwards. Each CPU has a clock of its own, which goes on only here: up
    /// to the time for which the timer is set.
    fn halt(&self, here: &Here<'_, Explored, L, W, CPUS, TASKS>, me: usize, now: Time) -> Time {
        if let Some(time) = here.due().filter(|_| !self.still) {
            let now = now.max(time);
            self.send(here.timer(now).calls);
            return now;
        }
        let message = &self.messages[me];
        while message.compare_exchange(1, 0, Acquire, Relaxed).is_err() {
            Explored::pause();
        }
        now
    }

    /// How often a task ends.
    fn lives(&self) -> usize {
        let steps = self.steps.iter().copied().flatten();
        TASKS
            + steps
                .filter(|step| matches!(step, Step::StartAgain(_) | Step::StartAfterTheEnd(_)))
                .count()
    }

    fn all_ended(&self) -> bool {
        self.ended.load(Acquire) == self.lives()
    }

    fn call_all(&self) {
        for cpu in 0..CPUS {
            self.call(cpu);
        }
    }

    /// The CPU has just switched to this task, and comes back when it is on its own stack again.
    fn run(&self, here: &Here<'_, Explored, L, W, CPUS, TASKS>, mut task: usize, now: Time) {
        loop {
            // SAFETY: that nobody else runs the task is what is tried.
            let mut at = unsafe { self.registers[task].read() };
            // At the start once more than needed: then nobody was left.
            self.send(here.left());
            let next = loop {
                let then = self.step(here, task, at);
                at += usize::from(!matches!(then, Then::Repeats));
                let why = match then {
                    Then::GoesOn => continue,
                    Then::Leaves(why) => why,
                    Then::Repeats => Why::Sleeps,
                };
                match here.next(why, now) {
                    Next::Same => {}
                    next => break next,
                }
            };
            // SAFETY: as above.
            unsafe { self.registers[task].write(at) };
            match next {
                Next::Run(other) => task = other,
                _ => break self.send(here.left()),
            }
        }
    }

    fn step(&self, here: &Here<'_, Explored, L, W, CPUS, TASKS>, task: usize, at: usize) -> Then {
        let unless = |has_it: bool| if has_it { Then::GoesOn } else { Then::Repeats };
        assert_eq!(here.running(), Some(task), "the task that runs");
        let Some(step) = self.steps[task].get(at) else {
            if self.ended.fetch_add(1, AcqRel) + 1 == self.lives() {
                self.call_all();
            }
            return Then::Leaves(Why::Ends);
        };
        match *step {
            Step::GiveUp => return Then::Leaves(Why::GivesUp),
            Step::Sleep => return Then::Leaves(Why::Sleeps),
            Step::SleepUntil(time) => return Then::Leaves(Why::SleepsUntil(time)),
            Step::Wake(other) => self.send(here.wake(other)),
            // SAFETY: that the two come one after the other is what is tried.
            Step::Give => unsafe { self.given.write(1) },
            // SAFETY: as above.
            Step::Get => assert_eq!(unsafe { self.given.read() }, 1, "what was given"),
            Step::StartAgain(other) => {
                while !here.claim(other) {
                    Explored::pause();
                }
                self.start_over(here, other);
            }
            Step::StartAfterTheEnd(other) => {
                if !here.claim_at_the_end(other) {
                    return Then::Repeats;
                }
                self.start_over(here, other);
            }
            Step::WaitForTheEnd(other) => {
                if !here.claim_at_the_end(other) {
                    return Then::Repeats;
                }
                self.send(here.give_back(other));
            }
            Step::Claim(other) => {
                while !here.claim(other) {
                    Explored::pause();
                }
            }
            Step::GiveNumberBack(other) => self.send(here.give_back(other)),
            Step::Take(after) => return unless(self.take(here, after)),
            Step::GiveBack(after) => self.give_back(here, after),
            Step::TakeOnce(after) => {
                if !self.take(here, after) {
                    return Then::Leaves(Why::Sleeps);
                }
            }
            Step::LoopUntilFree(after) => {
                while !self.take_if_free(here, after) {
                    Explored::pause();
                }
            }
            Step::Note => self.waiters.enter(here),
            Step::NoteUnlessGiven(after) => {
                // SAFETY: that the lock orders it is what is tried.
                let given = unsafe { self.given.read() } != 0;
                if !given {
                    self.waiters.enter(here);
                }
                self.give_back(here, after);
                if !given {
                    return Then::Leaves(Why::Sleeps);
                }
            }
            Step::LeaveList => {
                self.waiters.leave(here);
            }
            Step::WakeFirst => self.send(self.waiters.wake_first(here)),
            Step::LoopThenTake => {
                while self.free.holder_runs(here) {
                    Explored::pause();
                }
                return unless(self.free.take(here));
            }
            // SAFETY: that only one task at a time gets here is what is tried.
            Step::Add => unsafe { self.added.write(self.added.read() + 1) },
            Step::TakeOne => return unless(self.count.take(here)),
            Step::GiveOne => self.send(self.count.give(here)),
            Step::Set => {
                self.there.fetch_add(1, Relaxed);
            }
            Step::SetAndWakeAll => {
                self.there.fetch_add(1, Relaxed);
                self.send(self.waiters.wake_all(here));
            }
            Step::LoopUntil(count) => {
                while self.there.load(Relaxed) < count {
                    Explored::pause();
                }
            }
            Step::Wait(how) if self.wait(here, how) => return Then::Leaves(Why::Sleeps),
            Step::Wait(_) => {}
        }
        Then::GoesOn
    }

    fn take(&self, here: &Here<'_, Explored, L, W, CPUS, TASKS>, after: After) -> bool {
        match after {
            After::Free => self.free.take(here),
            After::HandedOver => self.handed.take(here),
            After::HandedOverAfterOne => self.after_one.take(here),
        }
    }

    fn take_if_free(&self, here: &Here<'_, Explored, L, W, CPUS, TASKS>, after: After) -> bool {
        match after {
            After::Free => self.free.take_if_free(here),
            After::HandedOver => self.handed.take_if_free(here),
            After::HandedOverAfterOne => self.after_one.take_if_free(here),
        }
    }

    fn give_back(&self, here: &Here<'_, Explored, L, W, CPUS, TASKS>, after: After) {
        self.send(match after {
            After::Free => self.free.give_back(here),
            After::HandedOver => self.handed.give_back(here),
            After::HandedOverAfterOne => self.after_one.give_back(here),
        });
    }

    fn start_over(&self, here: &Here<'_, Explored, L, W, CPUS, TASKS>, task: usize) {
        // SAFETY: that nobody uses the stack any more is what is tried.
        unsafe { self.registers[task].write(0) };
        self.send(here.start(task, 0));
    }

    fn wait(&self, here: &Here<'_, Explored, L, W, CPUS, TASKS>, how: How) -> bool {
        // The lock of the list, or the wakeup, brings with it what was written before.
        let there = || self.there.load(Relaxed) != 0;
        match how {
            How::Counted => !there(),
            How::NoteThenLook => {
                self.waiters.enter(here);
                !(there() && self.waiters.leave(here))
            }
            How::AtOnce => self.waiters.enter_unless(here, there),
            How::LookThenNote => {
                let waits = !there();
                if waits {
                    self.waiters.enter(here);
                }
                waits
            }
        }
    }
}

impl<W: Way, const CPUS: usize, const TASKS: usize> Case for Machine<W, CPUS, TASKS> {
    fn cpus(&self) -> usize {
        CPUS
    }

    fn cpu(&self, me: usize) {
        // SAFETY: this is the CPU, and nothing interrupts it.
        let here = unsafe { self.scheduler.here(me) };
        let mut halted = (1..=self.halted).contains(&me);
        if let Some(task) = self.begins.filter(|_| me == 0) {
            self.run(&here, task, 0);
        }
        let mut now = 0;
        loop {
            if mem::take(&mut halted) || here.about_to_halt() {
                if self.ends.is_some() && here.only_waits(CPUS) && !self.all_ended() {
                    self.noticed.store(1, Release);
                    self.call_all();
                }
                now = self.halt(&here, me, now);
                // At the end everybody gets a message.
                if self.all_ended() || self.ends.is_some() && self.noticed.load(Acquire) != 0 {
                    break;
                }
            }
            if let Next::Run(task) = here.next(Why::Idle, now) {
                self.run(&here, task, now);
            }
        }
    }

    fn end(&self, _said: &mut Vec<usize>) {
        if let Some(ends) = self.ends {
            assert_eq!(self.noticed.load(Relaxed), usize::from(!ends), "noticed");
            if !ends {
                return;
            }
        }
        let steps = self.steps.iter().copied().flatten();
        let adds = steps.filter(|step| matches!(step, Step::Add)).count();
        if adds > 0 {
            // SAFETY: all have ended.
            assert_eq!(unsafe { self.added.read() }, adds, "nothing is lost");
        }
        for (task, steps) in self.steps.iter().enumerate() {
            // SAFETY: all have ended.
            let at = unsafe { self.registers[task].read() };
            assert_eq!(at, steps.len() + 1, "steps of task {task}");
        }
    }
}
