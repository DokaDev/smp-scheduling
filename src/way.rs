// SPDX-License-Identifier: GPL-2.0-or-later
//! How the tasks are shared among the CPUs. Parameters of the type: nothing of this is looked at while
//! the kernel runs.

/// Where the ready tasks are.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Queues {
    /// All in one, behind one lock.
    One,
    /// One for each CPU, each behind a lock of its own.
    Each,
}

/// What a CPU takes from the queue of another one when it has nothing left.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Takes {
    pub many: Many,
    pub which: Which,
    pub from: From,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Many {
    One,
    /// Rounded up.
    Half,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Which {
    /// Those that have waited longest.
    Oldest,
    /// Those that came last.
    Newest,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum From {
    /// From the longest queue. Of equally long ones the first after the own number.
    Longest,
    /// From the next CPU that has any, in the order of the numbers.
    Next,
}

/// Each CPU compares its queue with the longest one from time to time.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Evens {
    /// So many turns lie between. Two tasks that share a CPU take turns, and the one that waits is moved.
    /// After an even number of turns that is the one that came last, each time, and the other one shares
    /// for ever. After an odd number it is the other one.
    pub every: usize,
    /// So many turns more or less, by chance, and anew after each time. Then no task is the one that
    /// shares for ever. Less than `every`.
    pub around: usize,
    /// It takes half of the difference, rounded down but at least one, if the difference is at least so
    /// much. With 1 a task that is too many goes round, with 2 it stays where it is. With more a CPU that
    /// has nothing to do never gets a single task that waits. What a CPU runs counts too. That of the
    /// others cannot be seen: each is taken to run one.
    pub from: usize,
    /// Whether it takes tasks too that came from another queue and have not run since. Then a task can go
    /// from queue to queue for ever and never run. If not, only a CPU that has nothing else takes them.
    pub again: bool,
}

/// Where a task goes that was asleep.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Woken {
    /// To the CPU that ran it last.
    WhereItRan,
    /// To the CPU that wakes it.
    WhereItIsWoken,
    /// To one that has halted: the one that ran it last, or the one that wakes it, or the first one. If
    /// there is none, to the one that ran it last.
    ToHalted,
}

/// How a CPU that has put a task into a queue finds one that has halted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Halted {
    /// Each CPU notes it in a word of its own, and all are asked.
    EachAsked,
    /// All note it in one word.
    OneWord,
}

/// What keeps a task from running on two stacks at once: it gives up or is woken while the CPU it ran on
/// still saves its registers. Forms other than the first one are there for one queue only.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Saved {
    /// Nobody else sees the task before `left`. The CPU that ran it puts it back there.
    PutBackByLeft,
    /// It is in the queue at once, and others pass it over until `left`. Only a CPU that has no task
    /// waits for that.
    PassedOver,
    /// It is in the queue at once, and who takes it out waits for `left`. The old task goes in and the
    /// next one comes out in one step, so a CPU waits only for one that has made its step before.
    WaitedFor,
    /// It is in the queue at once, and the lock of the queue is held until `left`.
    LockHeld,
    /// Like `WaitedFor`, but in two steps. To see it go wrong.
    WaitedForInTwoSteps,
    /// Nothing. To see it go wrong.
    NotLookedAt,
}

/// When a CPU that is about to halt notes that it has nothing to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Noted {
    /// Before the last look at the queues, or in one step with it.
    BeforeLastLook,
    /// After it. To see it go wrong.
    AfterLastLook,
}

/// Which locks a CPU holds while it takes from the queue of another one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Held {
    /// That of the other queue, and afterwards that of its own.
    OneAtATime,
    /// Its own, and then that of the other queue too. To see it go wrong.
    OwnFirst,
}

pub trait Way: 'static {
    const QUEUES: Queues;
    const TAKES: Option<Takes> = None;
    const EVENS: Option<Evens> = None;
    const WOKEN: Woken = Woken::WhereItRan;
    const HALTED: Halted = Halted::EachAsked;
    const SAVED: Saved = Saved::PutBackByLeft;
    const NOTED: Noted = Noted::BeforeLastLook;
    const HELD: Held = Held::OneAtATime;
    /// Whether others can see which tasks run, for who looks in a loop before it sleeps.
    const SHOWS_RUNNING: bool = false;
}

/// All ready tasks in one queue. Each CPU takes the next one.
pub struct OneQueue;

impl Way for OneQueue {
    const QUEUES: Queues = Queues::One;
}

/// A queue for each CPU. A task stays where it was started.
pub struct Fixed;

impl Way for Fixed {
    const QUEUES: Queues = Queues::Each;
}

/// A queue for each CPU, and one that has nothing left takes from the longest.
pub struct Taking;

impl Way for Taking {
    const QUEUES: Queues = Queues::Each;
    const TAKES: Option<Takes> = Some(TAKES);
}

/// A queue for each CPU, and each one compares from time to time. One that has halted does so too, at
/// its timer.
pub struct EveningOut;

impl Way for EveningOut {
    const QUEUES: Queues = Queues::Each;
    const EVENS: Option<Evens> = Some(EVENS);
}

/// The last two together.
pub struct Both;

impl Way for Both {
    const QUEUES: Queues = Queues::Each;
    const TAKES: Option<Takes> = Some(TAKES);
    const EVENS: Option<Evens> = Some(EVENS);
}

pub const TAKES: Takes = Takes {
    many: Many::One,
    which: Which::Oldest,
    from: From::Longest,
};

pub const EVENS: Evens = Evens {
    every: 4,
    around: 0,
    from: 1,
    again: false,
};

/// One queue, and a task that still has to be left is passed over.
pub struct PassedOver;

impl Way for PassedOver {
    const QUEUES: Queues = Queues::One;
    const SAVED: Saved = Saved::PassedOver;
}

/// One queue, and who takes a task that still has to be left waits for that.
pub struct WaitedFor;

impl Way for WaitedFor {
    const QUEUES: Queues = Queues::One;
    const SAVED: Saved = Saved::WaitedFor;
}

/// One queue, and its lock is held while a CPU switches.
pub struct LockHeld;

impl Way for LockHeld {
    const QUEUES: Queues = Queues::One;
    const SAVED: Saved = Saved::LockHeld;
}

/// For a try that has to go wrong: two CPUs wait for each other.
pub struct WaitedForInTwoSteps;

impl Way for WaitedForInTwoSteps {
    const QUEUES: Queues = Queues::One;
    const SAVED: Saved = Saved::WaitedForInTwoSteps;
}

/// For a try that has to go wrong: two CPUs on one stack.
pub struct NothingWaitsForLeft;

impl Way for NothingWaitsForLeft {
    const QUEUES: Queues = Queues::One;
    const SAVED: Saved = Saved::NotLookedAt;
}

/// For a try that has to go wrong: a CPU halts while a task is ready.
pub struct NotesTooLate;

impl Way for NotesTooLate {
    const QUEUES: Queues = Queues::One;
    const NOTED: Noted = Noted::AfterLastLook;
}
