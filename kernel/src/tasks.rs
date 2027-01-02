// SPDX-License-Identifier: GPL-2.0-or-later
//! The tasks: who is next comes from the library, this makes the CPU follow.
//!
//! A CPU that has nothing to do is on its own main stack and halts there. That is not a task: it never
//! lies in a queue, so no other CPU can get it, and it is always there for a CPU whose task has ended or
//! waits.
//!
//! Interrupts are off for as long as a CPU is in the library, and from the question who is next until it
//! has said that it has left the old stack. An interrupt that comes meanwhile waits: it finds the CPU
//! with one task or with the next one, and never with a lock of the library. So it may wake tasks.

use core::arch::asm;
use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::panic::Location;
use core::ptr::null_mut;
use core::sync::atomic::{
    AtomicBool, AtomicPtr, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release, SeqCst},
    fence,
};

use smp_locks::Lock;
use smp_locks::memory::Real;
use smp_locks::read_first::ReadFirst;
use smp_scheduling::way::{
    self, Both, EveningOut, Evens, Fixed, From, Halted, LockHeld, Many, Noted, NotesTooLate,
    NothingWaitsForLeft, OneQueue, PassedOver, Queues, Takes, Taking, WaitedFor,
    WaitedForInTwoSteps, Way, Which, Woken,
};
use smp_scheduling::{Calls, Here, Next, Place, Scheduler, Why};

use crate::cpu::{self, CPUS, Cpu, InterruptsOff, MOST, Wait};
use crate::report::{self, Limit};
use crate::stacks::Stack;
use crate::switch::{first, switch};
use crate::{apic, run};

pub const TASKS: usize = 32;

/// In the place of the number of a task: the main stack of the CPU.
const MAIN: usize = TASKS;

/// Of the queues. One that does not keep the order: with a lock that does, all wait for a CPU that the
/// machine underneath has taken away.
pub type QueueLock = ReadFirst<Real>;

/// The same lock. Without a difference the compiler sees that the library's code for `OneQueueAgain` is that for
/// `OneQueue`, and makes it once for both.
pub struct QueueLockAgain(QueueLock);

impl Lock<Real> for QueueLockAgain {
    const NEW: Self = Self(QueueLock::NEW);

    type Place = ();
    const NEW_PLACE: () = ();

    #[inline]
    unsafe fn lock(&self, place: &()) {
        // SAFETY: no instruction at all.
        unsafe { asm!("/* again */", options(nomem, nostack, preserves_flags)) };
        // SAFETY: the caller's.
        unsafe { self.0.lock(place) };
    }

    #[inline]
    unsafe fn unlock(&self, place: &()) {
        // SAFETY: the caller's.
        unsafe { self.0.unlock(place) };
    }
}

/// This CPU in the library.
pub type Me<'a, W> = Here<'a, Real, <W as Sharing>::QueueLock, <W as Sharing>::Way, MOST, TASKS>;

/// A way to share the tasks, with the queues that belong to it: each has its own, so that the library is
/// not asked at run time which one it is.
pub trait Sharing: Sized + 'static {
    /// What the library is asked for. `Watched` names the same one, so nothing of it can be forgotten there.
    type Way: Way;
    type QueueLock: Lock<Real>;
    const NAME: &'static str;
    /// See `Watched`.
    const IS_WATCHED: bool = false;
    /// How long each task runs, and how the turns lie to each other: see `ran_of`, `turn_was_late` and
    /// `Ran::together`. That costs something in each switch.
    const COUNTS_TIMES: bool = Self::IS_WATCHED;
    /// A CPU without a task looks for one in a loop and does not halt.
    const LOOPS: bool = false;
    const HALT: extern "C" fn() = cpu::halt_until_interrupt;
    /// Otherwise it is there to be seen losing them, and `look_for_lost_calls` leaves it out.
    const KEEPS_WAKEUPS: bool = matches!(Self::Way::NOTED, Noted::BeforeLastLook);
    /// Whether a CPU that puts a task into a queue looks there again before it halts.
    const LOOKS_AGAIN: bool =
        matches!(Self::Way::QUEUES, Queues::One) || Self::Way::TAKES.is_some();

    fn all() -> &'static Scheduler<Real, Self::QueueLock, Self::Way, MOST, TASKS>;
}

macro_rules! sharing {
    ($lock:ty; $($shown:ty => $way:ty: $name:literal { $($other:item)* })+) => {
        $(impl Sharing for $shown {
            type Way = $way;
            type QueueLock = $lock;
            const NAME: &'static str = $name;
            $($other)*

            #[inline(always)]
            fn all() -> &'static Scheduler<Real, $lock, $way, MOST, TASKS> {
                static ALL: Scheduler<Real, $lock, $way, MOST, TASKS> = Scheduler::NEW;
                &ALL
            }
        })+
    };
}

/// The same way, and the CPU looks before each switch whether another one is still on the stack where it
/// wants to go. That is counted, and it waits until the other one has left: a way that does not prevent
/// it shows that, and damages nothing. So no try may say that all was right without a look at that number,
/// see `seen`. It counts as well how often its timer was due during a switch,
/// how long each task ran, and how long a CPU halted beside a task that was ready.
pub struct Watched<W>(PhantomData<W>);

/// One queue, and interrupts go on before the halt and not together with it. To see it go wrong.
pub struct HaltsTooLate;

impl Way for HaltsTooLate {
    const QUEUES: Queues = Queues::One;
}

/// A queue for each CPU, and everything that is different in `Taking` and can be chosen: half of the queue
/// of the next CPU that has any, those that came last, a task that is woken goes to the CPU that wakes it,
/// and all CPUs note in one word that they have halted.
pub struct TakingHalf;

impl Way for TakingHalf {
    const QUEUES: Queues = Queues::Each;
    const TAKES: Option<Takes> = Some(Takes {
        many: Many::Half,
        which: Which::Newest,
        from: From::Next,
    });
    const WOKEN: Woken = Woken::WhereItIsWoken;
    const HALTED: Halted = Halted::OneWord;
}

/// Like `Taking`, and a task that is woken goes to a CPU that has halted, if there is one.
pub struct ToHalted;

impl Way for ToHalted {
    const QUEUES: Queues = Queues::Each;
    const TAKES: Option<Takes> = Taking::TAKES;
    const WOKEN: Woken = Woken::ToHalted;
}

/// One queue, and others see whether a task runs.
pub struct ShowsRunning;

impl Way for ShowsRunning {
    const QUEUES: Queues = Queues::One;
    const SHOWS_RUNNING: bool = true;
}

/// One queue once more. What is measured with both names has to come out the same.
pub struct OneQueueAgain;

/// Likewise, with own queues.
pub struct TakingAgain;

/// The same way without what `Watched` looks at, and only how long each task runs is counted.
pub struct Timed<W>(PhantomData<W>);

/// Like `EveningOut`, with other numbers of turns between two looks.
pub struct EveningOutBy<const EVERY: usize, const AROUND: usize>;

impl<const EVERY: usize, const AROUND: usize> Way for EveningOutBy<EVERY, AROUND> {
    const QUEUES: Queues = Queues::Each;
    const EVENS: Option<Evens> = Some(Evens {
        every: EVERY,
        around: AROUND,
        ..way::EVENS
    });
}

/// The same way, see `Sharing::LOOPS`.
pub struct Loops<W>(PhantomData<W>);

sharing! {
    QueueLockAgain;
    OneQueueAgain => OneQueue: "one_queue_again" {}
    TakingAgain => Taking: "taking_again" {}
    Timed<OneQueueAgain> => OneQueue: "one_queue_again" {
        const COUNTS_TIMES: bool = true;
    }
}

sharing! {
    QueueLock;
    OneQueue => OneQueue: "one_queue" {}
    Timed<OneQueue> => OneQueue: "one_queue" {
        const COUNTS_TIMES: bool = true;
    }
    Timed<Fixed> => Fixed: "fixed" {
        const COUNTS_TIMES: bool = true;
    }
    Timed<Taking> => Taking: "taking" {
        const COUNTS_TIMES: bool = true;
    }
    Timed<EveningOut> => EveningOut: "evening_out" {
        const COUNTS_TIMES: bool = true;
    }
    Timed<EveningOutBy<5, 0>> => EveningOutBy<5, 0>: "evening_out_every_5" {
        const COUNTS_TIMES: bool = true;
    }
    Timed<EveningOutBy<4, 2>> => EveningOutBy<4, 2>: "evening_out_every_2_to_6" {
        const COUNTS_TIMES: bool = true;
    }
    Loops<OneQueue> => OneQueue: "one_queue_in_a_loop" {
        const LOOPS: bool = true;
    }
    Loops<Taking> => Taking: "taking_in_a_loop" {
        const LOOPS: bool = true;
    }
    Watched<Loops<OneQueue>> => OneQueue: "one_queue_in_a_loop" {
        const IS_WATCHED: bool = true;
        const LOOPS: bool = true;
    }
    Watched<Loops<Taking>> => Taking: "taking_in_a_loop" {
        const IS_WATCHED: bool = true;
        const LOOPS: bool = true;
    }
    Watched<EveningOutBy<5, 0>> => EveningOutBy<5, 0>: "evening_out_every_5" {
        const IS_WATCHED: bool = true;
    }
    Watched<EveningOutBy<4, 2>> => EveningOutBy<4, 2>: "evening_out_every_2_to_6" {
        const IS_WATCHED: bool = true;
    }
    ShowsRunning => ShowsRunning: "shows_running" {}
    NotesTooLate => NotesTooLate: "notes_too_late" {}
    Watched<NotesTooLate> => NotesTooLate: "notes_too_late" {
        const IS_WATCHED: bool = true;
    }
    HaltsTooLate => HaltsTooLate: "halts_too_late" {
        const HALT: extern "C" fn() = cpu::halt_after_interrupts_on;
        const KEEPS_WAKEUPS: bool = false;
    }
    WaitedForInTwoSteps => WaitedForInTwoSteps: "waited_for_in_two_steps" {}
    PassedOver => PassedOver: "passed_over" {}
    WaitedFor => WaitedFor: "waited_for" {}
    LockHeld => LockHeld: "lock_held" {}
    Fixed => Fixed: "fixed" {}
    Taking => Taking: "taking" {}
    ToHalted => ToHalted: "to_halted" {}
    EveningOut => EveningOut: "evening_out" {}
    Both => Both: "both" {}
    TakingHalf => TakingHalf: "taking_half" {}
    Watched<OneQueue> => OneQueue: "one_queue" {
        const IS_WATCHED: bool = true;
    }
    Watched<NothingWaitsForLeft> => NothingWaitsForLeft: "nothing_waits" {
        const IS_WATCHED: bool = true;
    }
    Watched<PassedOver> => PassedOver: "passed_over" {
        const IS_WATCHED: bool = true;
    }
    Watched<WaitedFor> => WaitedFor: "waited_for" {
        const IS_WATCHED: bool = true;
    }
    Watched<LockHeld> => LockHeld: "lock_held" {
        const IS_WATCHED: bool = true;
    }
    Watched<Fixed> => Fixed: "fixed" {
        const IS_WATCHED: bool = true;
    }
    Watched<Taking> => Taking: "taking" {
        const IS_WATCHED: bool = true;
    }
    Watched<TakingHalf> => TakingHalf: "taking_half" {
        const IS_WATCHED: bool = true;
    }
    Watched<ToHalted> => ToHalted: "to_halted" {
        const IS_WATCHED: bool = true;
    }
    Watched<EveningOut> => EveningOut: "evening_out" {
        const IS_WATCHED: bool = true;
    }
    Watched<Both> => Both: "both" {
        const IS_WATCHED: bool = true;
    }
}

/// In `Own::halted`.
const HALTS: u64 = 1 << 63;
/// In `Task::ran`.
const RUNS: u64 = 1 << 63;

/// Of a CPU. Only the CPU itself writes here, with interrupts off.
pub struct Own {
    /// Whose stack it is on.
    running: AtomicUsize,
    /// Where the main stack goes on.
    main: AtomicU64,
    /// When the turn of the task began.
    began: AtomicU64,
    /// Until when it goes on at least, or 0. See `begin_turn`, which also counts how often a task got more.
    goes_until: AtomicU64,
    given_more: AtomicU64,
    /// How long after the end of the turn before its task has its own one, or `u64::MAX` if nothing ran here
    /// before. And how many turns began here right after one on another CPU. Only with `COUNTS_TIMES`.
    turn_late: AtomicU64,
    together: AtomicU64,
    halts: AtomicU64,
    /// When it halted last, and when it went on. The first one is the later one for as long as it halts.
    halt_began: AtomicU64,
    /// How long it has halted in this run. While it halts: `HALTS`, and when that began less what was before. So
    /// one look from another CPU is enough, and finds the halt that goes on as well.
    halted: AtomicU64,
    /// What `Cpu::calls` was before it looked for work the last time.
    calls_before: AtomicU64,
    /// The next timer takes the CPU from the task, whether its turn is over or not.
    is_cut_off: AtomicBool,
    halt_ended: AtomicU64,
    /// How often a turn was over and the task went on, although more tasks were there than CPUs.
    went_on: AtomicU64,
    /// When it looked for its first task, after all CPUs that take part had come.
    came: AtomicU64,
    went: AtomicU64,
    /// How many turns of all tasks had begun by then.
    came_after: AtomicU64,
    /// When it looked for a task last, and the longest time between two looks.
    asked: AtomicU64,
    longest_unasked: AtomicU64,
    /// Halts of a CPU that had had a task before.
    halts_after_work: AtomicU64,
    had_work: AtomicBool,
    /// When the next interrupt of `interrupted` is due.
    next_interrupt: AtomicU64,
    watched: WatchedCpu,
}

/// See `Watched`.
struct WatchedCpu {
    /// Whose stack it leaves, or `MAIN`.
    leaves: AtomicUsize,
    /// The last switch.
    began: AtomicU64,
    ended: AtomicU64,
    /// How often another CPU was still on the stack.
    met: AtomicU64,
    /// How often the timer was due during a switch.
    between: AtomicU64,
    /// When another CPU called it last. See `longest_step` for the others.
    called: AtomicU64,
    looked: AtomicU64,
    longest_step: AtomicU64,
}

impl Own {
    pub const fn new() -> Self {
        Own {
            running: AtomicUsize::new(MAIN),
            main: AtomicU64::new(0),
            began: AtomicU64::new(0),
            goes_until: AtomicU64::new(0),
            given_more: AtomicU64::new(0),
            turn_late: AtomicU64::new(u64::MAX),
            together: AtomicU64::new(0),
            halts: AtomicU64::new(0),
            halt_began: AtomicU64::new(0),
            halted: AtomicU64::new(0),
            calls_before: AtomicU64::new(0),
            is_cut_off: AtomicBool::new(false),
            halt_ended: AtomicU64::new(0),
            went_on: AtomicU64::new(0),
            came: AtomicU64::new(0),
            went: AtomicU64::new(0),
            came_after: AtomicU64::new(0),
            asked: AtomicU64::new(0),
            longest_unasked: AtomicU64::new(0),
            halts_after_work: AtomicU64::new(0),
            had_work: AtomicBool::new(false),
            next_interrupt: AtomicU64::new(u64::MAX),
            watched: WatchedCpu {
                leaves: AtomicUsize::new(MAIN),
                began: AtomicU64::new(0),
                ended: AtomicU64::new(0),
                met: AtomicU64::new(0),
                between: AtomicU64::new(0),
                called: AtomicU64::new(0),
                looked: AtomicU64::new(0),
                longest_step: AtomicU64::new(0),
            },
        }
    }

    fn halt_begins(&self) {
        // With KVM the clock can have gone back since the last halt ended. This one begins later nevertheless, or
        // it would look like one that is over.
        let now = cpu::now().max(self.halt_ended.load(Relaxed) + 1);
        let before = self.halted.load(Relaxed);
        self.halted.store(HALTS | (now - before), Relaxed);
        self.halt_began.store(now, Release);
    }

    /// Once for each halt, whoever comes first: the handler that has ended it, or the CPU behind it. So the time in
    /// the handler is not in `halted`, and not in `HALTED_BESIDE_WORK`.
    fn halt_ends(&self) {
        let began = self.halt_began.load(Relaxed);
        if began <= self.halt_ended.load(Relaxed) {
            return;
        }
        // With KVM the clock can have gone back meanwhile. The CPU is awake nevertheless.
        let now = cpu::now().max(began);
        let before = self.halted.load(Relaxed) & !HALTS;
        self.halted.store(now - before, Relaxed);
        self.halt_ended.store(now, Release);
    }

    /// The number of the task, or -1.
    pub fn running(&self) -> isize {
        match self.running.load(Relaxed) {
            MAIN => -1,
            task => task as isize,
        }
    }
}

/// Written by the CPU that runs the task, with interrupts off.
#[repr(align(128))]
struct Task {
    /// Where it goes on when it has the CPU again.
    stack_pointer: AtomicU64,
    /// Where it runs, or ran last.
    cpu: AtomicUsize,
    turns: AtomicU64,
    /// It has not had a turn yet. `turns` also counts those of the tasks that had the number before.
    is_new: AtomicBool,
    /// How long it ran. While it runs: `RUNS`, and when its turn began less what was before. Only with
    /// `COUNTS_TIMES`.
    ran: AtomicU64,
    /// Turns on another CPU than the one before.
    moves: AtomicU64,
    /// Turns that the timer has ended, and the shortest of them.
    cuts: AtomicU64,
    shortest_cut: AtomicU64,
    has_ended: AtomicBool,
    /// For the report: how it lost the CPU last, and the place in the code. Null as long as it has not.
    lost_by: AtomicUsize,
    lost_at: AtomicPtr<Location<'static>>,
    watched: WatchedTask,
}

/// See `Watched`.
struct WatchedTask {
    /// When it lost the CPU last, and when it wants to be woken if it sleeps until a time.
    lost: AtomicU64,
    until: AtomicU64,
    sleeps: AtomicU64,
    /// Written by whoever wakes it, after that.
    wakeups: AtomicU64,
    woken: AtomicU64,
}

const SLEEPING: usize = 2;
const SLEEPING_UNTIL: usize = 3;
const LOST_BY: [&str; 4] = ["giving_up", "cut_off", "sleeping", "sleeping_until"];

static OF_TASKS: [Task; TASKS] = [const {
    Task {
        stack_pointer: AtomicU64::new(0),
        cpu: AtomicUsize::new(0),
        turns: AtomicU64::new(0),
        is_new: AtomicBool::new(false),
        ran: AtomicU64::new(0),
        moves: AtomicU64::new(0),
        cuts: AtomicU64::new(0),
        shortest_cut: AtomicU64::new(0),
        has_ended: AtomicBool::new(false),
        lost_by: AtomicUsize::new(0),
        lost_at: AtomicPtr::new(null_mut()),
        watched: WatchedTask {
            lost: AtomicU64::new(0),
            until: AtomicU64::new(0),
            sleeps: AtomicU64::new(0),
            wakeups: AtomicU64::new(0),
            woken: AtomicU64::new(0),
        },
    }
}; TASKS];

/// What all tasks do, with their numbers. A task ends when it returns.
type Work = dyn Fn(usize) + Sync;

struct Current(UnsafeCell<Option<*const Work>>);

// SAFETY: the first CPU writes it while there are no tasks, and the tasks read it.
unsafe impl Sync for Current {}

static WORK: Current = Current(UnsafeCell::new(None));

/// See `interrupted`: what the timer calls, and how often in steps of the time stamp counter, or 0.
static INTERRUPT: Interrupt = Interrupt(UnsafeCell::new(None));
static INTERVAL: AtomicU64 = AtomicU64::new(0);

struct Interrupt(UnsafeCell<Option<*const (dyn Fn() + Sync)>>);

// SAFETY: the first CPU writes it while there are no tasks, and only handlers that come while there are
// tasks read it.
unsafe impl Sync for Interrupt {}

/// For a report: where the library has a task, and the way it asks for that.
static PLACE: PlaceOf = PlaceOf(UnsafeCell::new(None));

type AskPlace = fn(usize) -> Place;
struct PlaceOf(UnsafeCell<Option<AskPlace>>);

// SAFETY: the first CPU writes it while there are no tasks, and only a report reads it.
unsafe impl Sync for PlaceOf {}

fn place<W: Sharing>(task: usize) -> Place {
    // SAFETY: only `print` calls this, when all other CPUs have stopped.
    unsafe { W::all().place(task) }
}

/// While `during` has tasks, the timer of each CPU that takes part calls `what` about every `us`
/// microseconds, with interrupts off. Called by the first CPU while there are no tasks.
pub fn interrupted(us: u64, what: &(dyn Fn() + Sync), during: impl FnOnce() -> Ran) -> Ran {
    // SAFETY: there are no tasks before `during` and after it. The other lifetime is that of this call.
    unsafe {
        *INTERRUPT.0.get() = Some(core::mem::transmute::<
            *const (dyn Fn() + Sync + '_),
            *const (dyn Fn() + Sync),
        >(what));
    }
    INTERVAL.store(apic::from_us(us), Relaxed);
    let ran = during();
    INTERVAL.store(0, Relaxed);
    ran
}

/// See `interrupted`: this CPU calls `what` at this time next.
pub fn interrupt_at(time: u64) {
    let _off = InterruptsOff::new();
    let cpu = cpu::this();
    cpu.tasks.next_interrupt.store(time, Relaxed);
    timer_at_the_latest(cpu, time);
}

/// How many CPUs take part, how many tasks there were at the start, and how many have not ended.
static TAKE_PART: AtomicUsize = AtomicUsize::new(0);
static STARTED: AtomicUsize = AtomicUsize::new(0);
static LEFT: AtomicUsize = AtomicUsize::new(0);
/// How long a turn is.
static TURN: AtomicU64 = AtomicU64::new(NO_END);
/// How many CPUs have halted and have no timer set that could wake a task.
static WAIT_FOR_OTHERS: AtomicUsize = AtomicUsize::new(0);

/// A turn that does not end before the task gives up.
pub const NO_END: u64 = u64::MAX;

/// Of all tasks together, those that began later than the others as well.
pub struct Ran {
    /// How many numbers had a task that has ended.
    pub ended: usize,
    pub turns: u64,
    pub moves: u64,
    pub cuts: u64,
    /// The shortest turn that the timer has ended, or `u64::MAX`.
    pub shortest_cut: u64,
    /// The fewest moves of a task.
    pub least_moves: u64,
    /// Of the turns that the timer has ended, whether one was shorter than a turn.
    pub cut_too_early: bool,
    /// How often a CPU has halted.
    pub halts: u64,
    /// How often a turn was over and the task went on, although more tasks were there than CPUs.
    pub went_on: u64,
    /// How many turns began less than 10 us after one on another CPU. Only with `Sharing::COUNTS_TIMES`.
    pub together: u64,
    /// See `Watched`: how often the timer of a CPU was due during a switch.
    pub between: u64,
}

fn all_cpus(of: fn(&Own) -> &AtomicU64) -> u64 {
    CPUS.iter().map(|cpu| of(&cpu.tasks).load(Acquire)).sum()
}

/// How often a CPU wanted to go to a stack that another one had not left, since `on`. See `Watched`.
pub fn met_count() -> u64 {
    all_cpus(|own| &own.watched.met)
}

/// When this CPU had nothing to do any more in the last run, because all tasks had ended.
pub fn went(cpu: usize) -> u64 {
    CPUS[cpu].tasks.went.load(Relaxed)
}

/// When this CPU looked for its first task in the last run. All begin when the last one has come.
pub fn came(cpu: usize) -> u64 {
    CPUS[cpu].tasks.came.load(Relaxed)
}

/// How many turns had begun in the last run when this CPU looked for its first task, and the longest time
/// between two of its looks. For a try that is not `Watched`: whether a CPU was there at all.
pub fn looks_of(cpu: usize) -> (u64, u64) {
    let own = &CPUS[cpu].tasks;
    (
        own.came_after.load(Relaxed),
        own.longest_unasked.load(Relaxed),
    )
}

/// How often CPUs have halted that had had a task before, since `on`. One that comes late can find nothing
/// and halt: the others have two tasks each in their hands while they go from one to the next.
pub fn halts_after_work() -> u64 {
    all_cpus(|own| &own.halts_after_work)
}

/// How often CPUs have halted for want of work since `on`.
pub fn halt_count() -> u64 {
    all_cpus(|own| &own.halts)
}

/// Who sees the new number also sees what led to it.
fn add_one(counter: &AtomicU64) {
    counter.store(counter.load(Relaxed) + 1, Release);
}

/// Starts tasks with the numbers from 0 on, and lets the first `cpus` CPUs run them until all have
/// ended. If that takes longer than the limit the machine ends, and the report says where each task is.
///
/// Called by the first CPU, with interrupts off.
pub fn on<W: Sharing>(
    cpus: usize,
    tasks: usize,
    name: &'static str,
    limit_us: u64,
    turn_us: u64,
    work: &(dyn Fn(usize) + Sync),
) -> Ran {
    let begin = Begin {
        cpus,
        tasks,
        on: &|task| task % cpus,
    };
    begin.run::<W>(name, limit_us, turn_us, work)
}

/// The same with more to choose.
pub struct Begin<'a> {
    pub cpus: usize,
    pub tasks: usize,
    /// On which CPU a task begins, if the way gives a choice.
    pub on: &'a dyn Fn(usize) -> usize,
}

impl Begin<'_> {
    pub fn run<W: Sharing>(
        &self,
        name: &'static str,
        limit_us: u64,
        turn_us: u64,
        work: &(dyn Fn(usize) + Sync),
    ) -> Ran {
        begin::<W>(self, name, limit_us, turn_us, work)
    }
}

fn begin<W: Sharing>(
    begin: &Begin,
    name: &'static str,
    limit_us: u64,
    turn_us: u64,
    work: &(dyn Fn(usize) + Sync),
) -> Ran {
    let &Begin { cpus, tasks, .. } = begin;
    // SAFETY: there are no tasks now. The other lifetime is that of this call: it does not return before
    // all tasks have ended.
    unsafe {
        *WORK.0.get() = Some(core::mem::transmute::<
            *const (dyn Fn(usize) + Sync + '_),
            *const Work,
        >(work));
        *PLACE.0.get() = Some(place::<W>);
    }
    let turn = match turn_us {
        NO_END => NO_END,
        us => apic::from_us(us),
    };
    W::all().set_turn(turn as usize);
    TURN.store(turn, Relaxed);
    TAKE_PART.store(cpus, Relaxed);
    STARTED.store(tasks, Relaxed);
    LEFT.store(tasks, Relaxed);
    for Cpu { tasks: own, .. } in &CPUS {
        for counter in [
            &own.halts,
            &own.halts_after_work,
            &own.halt_began,
            &own.halt_ended,
            &own.halted,
            &own.together,
            &own.went_on,
            &own.watched.met,
            &own.watched.between,
        ] {
            counter.store(0, Relaxed);
        }
        own.had_work.store(false, Relaxed);
    }
    // All numbers: a task can get one later that had none at the start.
    for task in &OF_TASKS {
        let watched = &task.watched;
        for counter in [
            &task.turns,
            &task.moves,
            &task.cuts,
            &task.ran,
            &watched.sleeps,
            &watched.wakeups,
        ] {
            counter.store(0, Relaxed);
        }
        task.shortest_cut.store(u64::MAX, Relaxed);
        task.has_ended.store(false, Relaxed);
    }
    for (number, task) in OF_TASKS[..tasks].iter().enumerate() {
        act::<W>(|me| {
            assert!(me.claim(number), "task {number} has not ended");
            // SAFETY: the number was free, so the CPU has left the stack for good.
            let stack_pointer = unsafe { first(Stack::Task(number), first_turn::<W>) };
            task.stack_pointer.store(stack_pointer, Relaxed);
            task.is_new.store(true, Relaxed);
            task.watched.lost.store(cpu::now(), Relaxed);
            task.lost_by.store(0, Relaxed);
            let on = (begin.on)(number);
            task.cpu.store(on, Relaxed);
            task.lost_at.store(null_mut(), Relaxed);
            let calls = me.start(number, on);
            assert!(calls.is_empty(), "a CPU has halted before the start");
            calls
        });
    }
    apic::handle_timer(timer::<W>);
    const ALL: [usize; MOST] = {
        let mut all = [0; MOST];
        let mut number = 0;
        while number < all.len() {
            all[number] = number;
            number += 1;
        }
        all
    };
    run::on(&ALL[..cpus], name, limit_us, &|_| until_all_ended::<W>());
    apic::handle_timer_without_tasks();
    STARTED.store(0, Relaxed);
    if W::IS_WATCHED {
        IS_SEEN.store(true, Relaxed);
        MET.fetch_add(met_count(), Relaxed);
    }

    let tasks = || OF_TASKS.iter().filter(|task| task.turns.load(Relaxed) > 0);
    let all = |of: fn(&Task) -> &AtomicU64| tasks().map(move |task| of(task).load(Relaxed));
    Ran {
        ended: tasks().filter(|task| task.has_ended.load(Relaxed)).count(),
        turns: all(|task| &task.turns).sum(),
        moves: all(|task| &task.moves).sum(),
        cuts: all(|task| &task.cuts).sum(),
        least_moves: all(|task| &task.moves).min().unwrap_or(0),
        cut_too_early: all(|task| &task.shortest_cut).any(|cut| cut < turn),
        shortest_cut: all(|task| &task.shortest_cut).min().unwrap_or(u64::MAX),
        halts: halt_count(),
        went_on: all_cpus(|own| &own.went_on),
        together: all_cpus(|own| &own.together),
        between: all_cpus(|own| &own.watched.between),
    }
}

/// What a CPU does on its main stack while there are tasks.
fn until_all_ended<W: Sharing>() {
    let own = cpu::this();
    let next_interrupt = &own.tasks.next_interrupt;
    cpu::interrupts_off();
    let now = cpu::now();
    own.tasks.came.store(now, Relaxed);
    own.tasks.asked.store(now, Relaxed);
    own.tasks.longest_unasked.store(0, Relaxed);
    // The others have numbers from the runs before.
    let tasks = &OF_TASKS[..STARTED.load(Relaxed)];
    let begun = tasks.iter().map(|task| task.turns.load(Relaxed)).sum();
    own.tasks.came_after.store(begun, Relaxed);
    let interval = INTERVAL.load(Relaxed);
    if interval > 0 {
        next_interrupt.store(cpu::now() + interval, Relaxed);
    }
    if W::IS_WATCHED {
        // What was before the tasks is not a step.
        own.tasks.watched.looked.store(cpu::now(), Relaxed);
        own.tasks.watched.longest_step.store(0, Relaxed);
    }
    loop {
        // Comes back when there is nothing to do.
        change::<W>(Why::Idle, false);
        // Before the halt with interrupts off: the last task calls all CPUs after it has counted itself.
        if LEFT.load(Acquire) == 0 {
            break;
        }
        if W::LOOPS {
            look_in_a_loop::<W>();
            continue;
        }
        let mut halts = false;
        let mut waits_for_others = false;
        // Before it notes that it halts: from then on it is called.
        let calls = own.calls.load(Acquire);
        act::<W>(|me| {
            halts = me.about_to_halt();
            let due = due::<W>(own, me);
            // Two locked instructions on a line of all CPUs, so the form that is measured does without.
            waits_for_others = W::IS_WATCHED && W::LOOKS_AGAIN && due == u64::MAX && interval == 0;
            timer_at_the_latest(own, due);
            Calls::NOBODY
        });
        if halts {
            add_one(&own.tasks.halts);
            if own.tasks.had_work.load(Relaxed) {
                add_one(&own.tasks.halts_after_work);
            }
            own.waits(Wait::Work, 0);
            if waits_for_others {
                // Who puts a task into a queue has looked there again. So if all have halted nothing is in
                // any, and nobody is left who could wake a task.
                let halted = WAIT_FOR_OTHERS.fetch_add(1, AcqRel) + 1;
                let left = LEFT.load(Relaxed);
                if halted == TAKE_PART.load(Relaxed) && left > 0 {
                    report::all_wait(left);
                }
            }
            own.tasks.calls_before.store(calls, Relaxed);
            own.tasks.halt_begins();
            W::HALT();
            own.tasks.halt_ends();
            if W::IS_WATCHED {
                let watched = &own.tasks.watched;
                let is_called = own.calls.load(Acquire) != calls;
                // Otherwise it was the timer, and nothing has lasted too long.
                let since = match is_called {
                    true => watched.called.load(Relaxed),
                    false => cpu::now(),
                };
                watched.looked.store(since, Relaxed);
                look_at_clock(watched);
            }
            if waits_for_others {
                WAIT_FOR_OTHERS.fetch_sub(1, AcqRel);
            }
            own.waits(Wait::Nothing, 0);
        }
    }
    own.tasks.went.store(cpu::now(), Relaxed);
    next_interrupt.store(u64::MAX, Relaxed);
    cpu::interrupts_on();
}

/// Instead of the halt. Until a task is ready or all have ended. Interrupts are on meanwhile, and off only for each
/// look.
fn look_in_a_loop<W: Sharing>() {
    let number = cpu::this().number();
    let mut is_ready = false;
    cpu::interrupts_on();
    while !is_ready && LEFT.load(Acquire) > 0 {
        core::hint::spin_loop();
        act::<W>(|me| {
            is_ready = me.is_ready_for(number);
            Calls::NOBODY
        });
        if W::IS_WATCHED {
            gets_on();
        }
    }
    cpu::interrupts_off();
}

/// Asks the library something, or tells it what has happened, and sends the messages that come out. No
/// other call to it in between. As a function of its own it would cost a switch about 35 instructions more.
#[inline(always)]
pub fn act<W: Sharing>(what: impl FnOnce(&Me<'_, W>) -> Calls) {
    let _off = InterruptsOff::new();
    // SAFETY: interrupts are off, so this stays the CPU, and whoever else uses it here is done before or
    // begins afterwards. The queues are static. `change` and `arrive` see to it that `left` comes first
    // after a switch.
    let me = unsafe { W::all().here(cpu::this().number()) };
    what(&me).for_each(|cpu| {
        if W::IS_WATCHED {
            CPUS[cpu].tasks.watched.called.store(cpu::now(), Relaxed);
        }
        apic::call_one(cpu);
    });
}

/// For a handler that has come while a task runs: the task loses the CPU as soon as it takes interrupts again.
pub fn cut_off_now() {
    cpu::this().tasks.is_cut_off.store(true, Relaxed);
    apic::set_timer_and_wait();
}

/// Gives the CPU to the next task, or to the main stack if there is none. Comes back when the caller has
/// its next turn, perhaps on another CPU: what was asked of the CPU before this does not hold after it.
#[track_caller]
fn change<W: Sharing>(why: Why, cut: bool) {
    // SAFETY: both go to `switch`, as they are.
    unsafe { change_by::<W>(why, cut, |save, load| switch(save, load)) };
}

/// # Safety
/// `call` passes both to `switch`, once.
#[inline(always)]
#[track_caller]
unsafe fn change_by<W: Sharing>(why: Why, cut: bool, call: impl FnOnce(*mut u64, u64)) {
    let _off = InterruptsOff::new();
    let cpu = cpu::this();
    let own = &cpu.tasks;
    // The turn of the next task begins here. `next` may have to wait, for a lock or for `left`, and that
    // time counts for the next task. The library counts the end of the turn from the same number.
    let now = cpu::now();
    // Only this CPU writes there. A `swap` would be a locked instruction in each switch.
    let unasked = now.saturating_sub(own.asked.load(Relaxed));
    own.asked.store(now, Relaxed);
    if unasked > own.longest_unasked.load(Relaxed) {
        own.longest_unasked.store(unasked, Relaxed);
    }
    if W::IS_WATCHED {
        look_at_clock(&own.watched);
        if why == Why::Sleeps {
            add_one(&OF_TASKS[own.running.load(Relaxed)].watched.sleeps);
        }
    }
    let mut next = Next::Same;
    act::<W>(|me| {
        next = me.next(why, now as usize);
        match next {
            Next::Run(_) => begin_turn(cpu, now),
            Next::Same if why == Why::GivesUp => begin_turn(cpu, now),
            Next::Nothing => own.goes_until.store(0, Relaxed),
            Next::Same => {}
        }
        timer_at_the_latest(cpu, due::<W>(cpu, me));
        Calls::NOBODY
    });
    if W::IS_WATCHED {
        own.watched.looked.store(cpu::now(), Relaxed);
    }
    let to = match next {
        Next::Same => {
            // A wakeup that was there already does not begin a new turn.
            if why == Why::GivesUp {
                own.began.store(now, Relaxed);
            }
            if cut && LEFT.load(Relaxed) > TAKE_PART.load(Relaxed) {
                add_one(&own.went_on);
            }
            return;
        }
        Next::Run(task) => task,
        Next::Nothing => MAIN,
    };
    let from = own.running.load(Relaxed);
    if from != MAIN {
        if W::COUNTS_TIMES {
            let ran = &OF_TASKS[from].ran;
            ran.store(ran_until(ran.load(Relaxed), now), Relaxed);
        }
        if W::IS_WATCHED {
            OF_TASKS[from].watched.lost.store(now, Relaxed);
        }
        let lost_by = match why {
            Why::SleepsUntil(time) => {
                OF_TASKS[from].watched.until.store(time as u64, Relaxed);
                SLEEPING_UNTIL
            }
            Why::Sleeps => SLEEPING,
            _ => usize::from(cut),
        };
        let at = core::ptr::from_ref(Location::caller()).cast_mut();
        OF_TASKS[from].lost_by.store(lost_by, Relaxed);
        OF_TASKS[from].lost_at.store(at, Relaxed);
    }
    if cut {
        let task = &OF_TASKS[from];
        let length = now - own.began.load(Relaxed);
        add_one(&task.cuts);
        task.shortest_cut
            .store(task.shortest_cut.load(Relaxed).min(length), Relaxed);
    }
    if to != MAIN {
        if W::IS_WATCHED {
            look_for_halts::<W>(to, now);
        }
        if W::COUNTS_TIMES {
            count_times(cpu, from, to, now);
        }
        start_turn(cpu, to, now);
    }
    if W::IS_WATCHED {
        own.watched.began.store(now, Relaxed);
        own.watched.leaves.store(from, Release);
    }
    own.running.store(to, Release);
    if W::IS_WATCHED {
        wait_until_left(cpu, to);
    }
    let stack_pointer = |of: usize| match of {
        MAIN => &own.main,
        task => &OF_TASKS[task].stack_pointer,
    };
    // What `switch` asks for holds: the library gives a task to one CPU at a time, after the last one
    // has left its stack, and the main stack belongs to this CPU. Whoever is not running waits in this
    // function, or is new.
    call(
        stack_pointer(from).as_ptr(),
        stack_pointer(to).load(Relaxed),
    );
    arrive::<W>();
}

/// The first thing on every stack after a switch to it: the CPU has left the other one.
fn arrive<W: Sharing>() {
    let watched = &cpu::this().tasks.watched;
    if W::IS_WATCHED {
        watched.leaves.store(MAIN, Release);
        look_at_clock(watched);
    }
    act::<W>(|me| me.left());
    if W::IS_WATCHED {
        let now = cpu::now();
        watched.ended.store(now, Relaxed);
        watched.looked.store(now, Relaxed);
    }
}

/// CPUs do not wait for each other in a circle here. Each one has taken its next task before others could
/// take the one it leaves. So the one that it waits for has taken its own earlier. If one task was given to
/// two CPUs they do wait for each other, for good and with interrupts off. So that ends in a report.
fn wait_until_left(cpu: &Cpu, task: usize) {
    /// The machine underneath can take the other CPU away meanwhile. That was seen to last 171 ms.
    const MOST_US: u64 = 1_000_000;

    if task == MAIN {
        return;
    }
    // Two CPUs that go to the same stack write `running` and then look at that of the other one. Without
    // this both can miss each other.
    fence(SeqCst);
    let is_there = |other: &Cpu| {
        // In this order: a CPU writes `leaves` first and then `running`.
        other.tasks.running.load(Acquire) == task
            || other.tasks.watched.leaves.load(Acquire) == task
    };
    for other in CPUS.iter().filter(|other| other.number() != cpu.number()) {
        if is_there(other) {
            add_one(&cpu.tasks.watched.met);
            let begin = cpu::now();
            while is_there(other) {
                if cpu::now().saturating_sub(begin) > apic::from_us(MOST_US) {
                    report::limit(
                        Limit::StackInUse,
                        format_args!(
                            "task {task} has its turn here, and cpu {} has not left its stack for {MOST_US} us",
                            other.number()
                        ),
                    );
                }
                core::hint::spin_loop();
            }
        }
    }
}

/// Of what is in `Task::ran`.
fn ran_until(ran: u64, now: u64) -> u64 {
    if ran & RUNS == 0 {
        return ran;
    }
    now.saturating_sub(ran & !RUNS)
}

/// See `Sharing::COUNTS_TIMES`. Before `start_turn`, which writes `began` anew.
fn count_times(cpu: &Cpu, from: usize, to: usize, now: u64) {
    /// The clocks of two CPUs differ by less.
    const TOGETHER_US: u64 = 10;

    let own = &cpu.tasks;
    let late = match from {
        MAIN => u64::MAX,
        _ => {
            let end = own.began.load(Relaxed).saturating_add(TURN.load(Relaxed));
            now.saturating_sub(end)
        }
    };
    own.turn_late.store(late, Relaxed);
    let ran = &OF_TASKS[to].ran;
    ran.store(RUNS | (now - ran.load(Relaxed)), Relaxed);
    // To both sides: the other one can have looked at its clock a little later and been here first, and its clock can
    // be ahead.
    let apart = |other: &Cpu| other.tasks.began.load(Relaxed).abs_diff(now);
    let mut others = CPUS.iter().filter(|other| other.number() != cpu.number());
    if others.any(|other| apart(other) < apic::from_us(TOGETHER_US)) {
        add_one(&own.together);
    }
}

/// When the turn of the running task has begun.
pub fn turn_began() -> u64 {
    let _off = InterruptsOff::new();
    cpu::this().tasks.began.load(Relaxed)
}

/// How long this CPU has halted the last time.
pub fn last_halt() -> u64 {
    let _off = InterruptsOff::new();
    let own = &cpu::this().tasks;
    let began = own.halt_began.load(Relaxed);
    own.halt_ended.load(Relaxed).saturating_sub(began)
}

/// How long after the end of the turn before the running task has got its own one. `None` if nothing ran on this CPU
/// right before.
pub fn turn_was_late() -> Option<u64> {
    let _off = InterruptsOff::new();
    let late = cpu::this().tasks.turn_late.load(Relaxed);
    (late != u64::MAX).then_some(late)
}

fn look_at_clock(watched: &WatchedCpu) {
    let now = cpu::now();
    let step = now.saturating_sub(watched.looked.load(Relaxed));
    if step > watched.longest_step.load(Relaxed) {
        watched.longest_step.store(step, Relaxed);
    }
    watched.looked.store(now, Relaxed);
}

/// For a task that does nothing else for a while: this CPU has got on until now.
pub fn gets_on() {
    let _off = InterruptsOff::new();
    look_at_clock(&cpu::this().tasks.watched);
}

/// The longest time, since this was asked last, in which this CPU did not get on: between two looks at the
/// clock with a few instructions in between, or from a message to the end of the halt. Where it may wait for
/// a lock does not count. Only with `Watched`, and if the task calls `gets_on` all the time.
pub fn longest_step() -> u64 {
    let _off = InterruptsOff::new();
    let watched = &cpu::this().tasks.watched;
    look_at_clock(watched);
    watched.longest_step.swap(0, Relaxed)
}

static IS_SEEN: AtomicBool = AtomicBool::new(false);
static MET: AtomicU64 = AtomicU64::new(0);
static HALTED_BESIDE_WORK: AtomicU64 = AtomicU64::new(0);

/// Of all runs with a way that is `Watched`, since this was asked last.
pub struct Seen {
    /// See `met_count`.
    pub met: u64,
    /// The longest time that a CPU halted while a task was ready that it could run. That may be so for a
    /// moment, until the message has come or the CPU compares the queues.
    pub halted_beside_work: u64,
}

/// Nothing if there was no such run.
pub fn seen() -> Option<Seen> {
    let [met, halted_beside_work] = [&MET, &HALTED_BESIDE_WORK].map(|seen| seen.swap(0, Relaxed));
    IS_SEEN.swap(false, Relaxed).then_some(Seen {
        met,
        halted_beside_work,
    })
}

/// Who takes a task looks which CPUs have halted since it was ready. A task that nobody takes is not seen
/// here, but then the time of the try runs out. One that was woken through a list or a lock counts as
/// ready from now on only. The times come from the clocks of several CPUs, and only a long one decides
/// anything.
fn look_for_halts<W: Sharing>(number: usize, now: u64) {
    let task = &OF_TASKS[number];
    let watched = &task.watched;
    let lost = watched.lost.load(Relaxed);
    let ready = match task.lost_by.load(Relaxed) {
        SLEEPING if watched.wakeups.load(Acquire) < watched.sleeps.load(Relaxed) => now,
        SLEEPING => lost.max(watched.woken.load(Relaxed)),
        SLEEPING_UNTIL => lost.max(watched.until.load(Relaxed)),
        _ => lost,
    };
    let any = W::LOOKS_AGAIN || W::Way::EVENS.is_some();
    let on = task.cpu.load(Relaxed);
    for cpu in CPUS.iter().filter(|cpu| any || cpu.number() == on) {
        let began = cpu.tasks.halt_began.load(Acquire);
        let ended = cpu.tasks.halt_ended.load(Acquire);
        let end = if began > ended { now } else { ended };
        let both = end.saturating_sub(began.max(ready));
        if both > HALTED_BESIDE_WORK.load(Relaxed) {
            HALTED_BESIDE_WORK.fetch_max(both, Relaxed);
        }
    }
}

fn start_turn(cpu: &Cpu, task: usize, now: u64) {
    cpu.tasks.began.store(now, Relaxed);
    cpu.tasks.had_work.store(true, Relaxed);
    let number = cpu.number();
    let task = &OF_TASKS[task];
    if task.is_new.load(Relaxed) {
        task.is_new.store(false, Relaxed);
    } else if task.cpu.load(Relaxed) != number {
        add_one(&task.moves);
    }
    task.cpu.store(number, Relaxed);
    add_one(&task.turns);
}

fn due<W: Sharing>(cpu: &Cpu, me: &Me<'_, W>) -> u64 {
    let time = me.due().map_or(u64::MAX, |time| time as u64);
    // The library knows nothing of a turn that goes on for longer. Who sleeps until a time waits for its end too.
    time.max(cpu.tasks.goes_until.load(Relaxed))
}

/// `next` can have waited for longer than the turn that it gives, for a lock or for the CPU that leaves the stack. Then
/// the timer comes at once, and the task loses the CPU before its first instruction. Who takes it next waits for this
/// CPU, and comes too late in the same way: with turns of 50 us that went on for more than 30 in a row. So if it
/// happens twice in a row the turn begins anew, now.
fn begin_turn(cpu: &Cpu, began: u64) {
    if cpu.set_too_late.load(Relaxed) > 0 {
        begin_turn_after_late_one(cpu, began);
    } else {
        cpu.tasks.goes_until.store(0, Relaxed);
    }
}

#[cold]
fn begin_turn_after_late_one(cpu: &Cpu, began: u64) {
    let own = &cpu.tasks;
    let turn = TURN.load(Relaxed);
    let now = cpu::now();
    let mut until = 0;
    if now >= began.saturating_add(turn) {
        until = now.saturating_add(turn);
        add_one(&own.given_more);
    }
    own.goes_until.store(until, Relaxed);
}

/// Of all CPUs, since the start.
pub fn turns_given_more() -> u64 {
    all_cpus(|own| &own.given_more)
}

/// Setting the timer leaves the virtual machine. So one that comes too early stays as it is, and `timer`
/// looks at the time.
fn timer_at_the_latest(cpu: &Cpu, time: u64) {
    let time = time
        .min(cpu.deadline.load(Relaxed))
        .min(cpu.tasks.next_interrupt.load(Relaxed));
    let set = cpu.timer_set.load(Relaxed);
    if set == 0 || set > time {
        apic::set_timer(time);
    }
}

/// For a report: whose time the timer of this CPU was set to.
pub fn who_asked_for(time: u64) -> &'static str {
    let cpu = cpu::this();
    if time == cpu.tasks.next_interrupt.load(Relaxed) {
        "an interrupt of a try"
    } else if time == cpu.deadline.load(Relaxed) {
        "the end of the run"
    } else {
        "the library"
    }
}

/// The end of the interrupt was told to the controller before the switch: the next task runs outside of
/// this interrupt.
extern "C" fn timer<W: Sharing>(rip: u64) {
    let cpu = cpu::this();
    let was_due = cpu.timer_set.load(Relaxed);
    // `timer_came` notes the end of the halt. A second interrupt at the same place has not ended it.
    let ends_halt =
        W::IS_WATCHED && W::KEEPS_WAKEUPS && cpu::has_ended_halt(rip) && halts(cpu.number());
    let came = apic::timer_came(rip);
    if ends_halt {
        // Before the library is asked for anything: waking a task here can take the own note away.
        look_for_own_call::<W>(cpu);
    }
    let Some((now, _)) = came else {
        return;
    };
    let watched = &cpu.tasks.watched;
    if W::IS_WATCHED
        && (watched.began.load(Relaxed)..watched.ended.load(Relaxed)).contains(&was_due)
    {
        add_one(&watched.between);
    }
    let next_interrupt = &cpu.tasks.next_interrupt;
    let was_next = next_interrupt.load(Relaxed);
    if now >= was_next {
        let interval = INTERVAL.load(Relaxed);
        // Not always the same: tasks that repeat something would be interrupted at the same place each time.
        let next = now + interval + now % (interval / 4);
        // If that had passed already when it was set, this handler takes longer than the interval, and the
        // task has not got on by one instruction. With KVM that was seen for 2 ms: a handler that mostly
        // takes 20 us took more than 65. So now the task gets more time than all that took.
        let has_passed = cpu.set_too_late.load(Relaxed) > 0;
        let more = if has_passed { 2 * (now - was_next) } else { 0 };
        next_interrupt.store(next + more, Relaxed);
        // SAFETY: this CPU has a time for the next one only while it takes part, and `interrupted` keeps
        // the reference for longer.
        if let Some(what) = unsafe { *INTERRUPT.0.get() } {
            // SAFETY: as above.
            unsafe { (*what)() };
        }
    }
    let is_cut_off = cpu.tasks.is_cut_off.load(Relaxed);
    cpu.tasks.is_cut_off.store(false, Relaxed);
    let mut over = false;
    act::<W>(|me| {
        let timer = me.timer(now as usize);
        over = timer.over && now >= cpu.tasks.goes_until.load(Relaxed) || is_cut_off;
        if !over {
            // Comparing the queues can be due already, and stays so until a CPU without a task looks again.
            // With the timer set to that, the next interrupt would come at once, and it would never look.
            let due = Some(due::<W>(cpu, me)).filter(|time| *time > now);
            timer_at_the_latest(cpu, due.unwrap_or(u64::MAX));
        }
        timer.calls
    });
    if over {
        change::<W>(Why::GivesUp, true);
    }
}

/// Where a new task begins, with interrupts off.
extern "C" fn first_turn<W: Sharing>() -> ! {
    arrive::<W>();
    let task = cpu::this().tasks.running.load(Relaxed);
    // SAFETY: written before this task was started, and not again before it has ended.
    let work = unsafe { *WORK.0.get() }.expect("work for a task");
    cpu::interrupts_on();
    // SAFETY: `on` keeps the reference until all tasks have ended.
    unsafe { (*work)(task) };

    cpu::interrupts_off();
    OF_TASKS[task].has_ended.store(true, Release);
    if LEFT.fetch_sub(1, AcqRel) == 1 {
        if W::KEEPS_WAKEUPS {
            look_for_lost_calls::<W>();
        }
        call_all_others();
    }
    change::<W>(Why::Ends, false);
    unreachable!("a task that ended has the CPU")
}

/// When the last task has ended, before the others are called for that: has each of them got the messages that
/// were meant for it? Whoever calls a CPU takes its note away first, in the library, and then sends the
/// message. So one that halts without a note was called, and if that lasts, the message was lost. Nobody
/// calls it again then, and it wakes only when its timer comes. What lies in a queue because of that
/// need not show in a try, this does, whatever the message was for.
///
/// In a right kernel it is so for a moment: until the message is sent, and until its handler has begun.
///
/// The next interrupt that ends the halt heals it, and that can be the timer some 10 us later. For those
/// there is `look_for_own_call`.
fn look_for_lost_calls<W: Sharing>() {
    let own = cpu::this().number();
    // SAFETY: interrupts are off, so this stays the CPU, and `act` is not in use. The queues are static.
    let me = unsafe { W::all().here(own) };
    for cpu in (0..TAKE_PART.load(Relaxed)).filter(|cpu| *cpu != own) {
        is_lost_if_it_stays(|| halts(cpu) && !me.is_noted_halted(cpu));
    }
}

/// The timer of this CPU has ended its halt. If its note is gone, another CPU has taken it, and counts the call
/// next. If that does not come, whoever took the note calls nobody, and without the timer this CPU would
/// halt on.
///
/// Only where it is `Watched`: what is measured has no such look.
fn look_for_own_call<W: Sharing>(cpu: &Cpu) {
    // SAFETY: interrupts are off, so this stays the CPU, and it has halted outside of `act`. The queues are
    // static.
    let me = unsafe { W::all().here(cpu.number()) };
    if me.is_noted_halted(cpu.number()) {
        return;
    }
    let before = cpu.tasks.calls_before.load(Relaxed);
    // One is enough for a try, and each costs half a second.
    is_lost_if_it_stays(|| cpu.calls.load(Acquire) == before && LOST_CALLS.load(Relaxed) == 0);
}

fn is_lost_if_it_stays(looks_lost: impl Fn() -> bool) {
    /// The machine underneath can take one of the two CPUs away meanwhile. That was seen to last 171 ms.
    const MOST_US: u64 = 500_000;

    let begin = cpu::now();
    loop {
        // Before the look: if this CPU is away between the two, the look is the later one.
        let now = cpu::now();
        if !looks_lost() {
            return;
        }
        if now.saturating_sub(begin) > apic::from_us(MOST_US) {
            LOST_CALLS.fetch_add(1, Relaxed);
            return;
        }
        core::hint::spin_loop();
    }
}

static LOST_CALLS: AtomicU64 = AtomicU64::new(0);

/// How many calls were found to be lost, of all runs since this was asked last. There can have been more.
pub fn lost_calls() -> u64 {
    LOST_CALLS.swap(0, Relaxed)
}

/// All other CPUs that take part look again whether there is something to do.
pub fn call_all_others() {
    let _off = InterruptsOff::new();
    let own = cpu::this().number();
    (0..TAKE_PART.load(Relaxed))
        .filter(|cpu| *cpu != own)
        .for_each(apic::call_one);
}

/// The next task has its turn, and this one is behind all that are ready.
#[track_caller]
pub fn give_up<W: Sharing>() {
    change::<W>(Why::GivesUp, false);
}

/// Comes back after the next `wake` for this task, or at once if there was one since the last sleep.
#[track_caller]
pub fn sleep<W: Sharing>() {
    change::<W>(Why::Sleeps, false);
}

/// Comes back at this time or later. Nobody else wakes the task meanwhile.
#[track_caller]
pub fn sleep_until<W: Sharing>(time: u64) {
    change::<W>(Why::SleepsUntil(time as usize), false);
}

pub fn wake<W: Sharing>(task: usize) {
    wake_and::<W>(task, |_| ());
}

/// The same, and tells whom it calls for that.
pub fn wake_and<W: Sharing>(task: usize, tell: impl FnOnce(Calls)) {
    act::<W>(|me| {
        let calls = me.wake(task);
        tell(calls);
        calls
    });
    if W::IS_WATCHED {
        let watched = &OF_TASKS[task].watched;
        watched.woken.store(cpu::now(), Relaxed);
        watched.wakeups.fetch_add(1, Release);
    }
}

/// Whether this number was free. Then it is the caller's, for `start_claimed`.
pub fn claim<W: Sharing>(number: usize) -> bool {
    let mut is_free = false;
    act::<W>(|me| {
        is_free = me.claim(number);
        Calls::NOBODY
    });
    is_free
}

/// Sleeps until the task with this number has ended and its stack was left. Then the number is the
/// caller's. Returns how often it has slept for that.
pub fn claim_at_the_end<W: Sharing>(number: usize) -> u64 {
    for slept in 0.. {
        let mut is_free = false;
        act::<W>(|me| {
            is_free = me.claim_at_the_end(number);
            Calls::NOBODY
        });
        if is_free {
            return slept;
        }
        sleep::<W>();
    }
    unreachable!()
}

/// A new task with a claimed number, on the stack of the one that had it before.
pub fn start_claimed<W: Sharing>(number: usize, on: usize) {
    let _off = InterruptsOff::new();
    LEFT.fetch_add(1, AcqRel);
    if number >= STARTED.load(Relaxed) {
        // For a report.
        STARTED.fetch_max(number + 1, Relaxed);
    }
    if W::IS_WATCHED {
        wait_until_left(cpu::this(), number);
    }
    let task = &OF_TASKS[number];
    // SAFETY: the number was free, so the CPU has left the stack for good. Where the way does not see to
    // that, it has been waited for.
    let stack_pointer = unsafe { first(Stack::Task(number), first_turn::<W>) };
    task.stack_pointer.store(stack_pointer, Relaxed);
    for counter in [&task.watched.sleeps, &task.watched.wakeups] {
        counter.store(0, Relaxed);
    }
    task.is_new.store(true, Relaxed);
    task.has_ended.store(false, Relaxed);
    task.lost_by.store(0, Relaxed);
    task.lost_at.store(null_mut(), Relaxed);
    task.watched.lost.store(cpu::now(), Relaxed);
    task.cpu.store(on, Relaxed);
    act::<W>(|me| me.start(number, on));
}

/// The same as `give_up` for a try that looks at the registers directly before and after the switch: what
/// this function keeps on the stack for its caller would hide a mistake in there. `call` is not called if
/// the caller goes on at once.
///
/// # Safety
/// `call` passes both to `switch`, once.
#[track_caller]
pub unsafe fn give_up_by<W: Sharing>(call: impl FnOnce(*mut u64, u64)) {
    // SAFETY: the caller answers for it.
    unsafe { change_by::<W>(Why::GivesUp, false, call) };
}

/// How often the timer has ended a turn of this task since `on`.
pub fn cuts_of(task: usize) -> u64 {
    OF_TASKS[task].cuts.load(Relaxed)
}

/// See `Watched`: how long this task ran since `on`, in steps of the time stamp counter.
pub fn ran_of(task: usize) -> u64 {
    ran_until(OF_TASKS[task].ran.load(Relaxed), cpu::now())
}

/// Of the first ones, while they run.
pub fn moves_so_far(tasks: usize) -> u64 {
    let moves = |task: &Task| task.moves.load(Relaxed);
    OF_TASKS[..tasks].iter().map(moves).sum()
}

pub fn turns_so_far(tasks: usize) -> u64 {
    let turns = |task: &Task| task.turns.load(Relaxed);
    OF_TASKS[..tasks].iter().map(turns).sum()
}

/// How many turns began less than 10 us from one on another CPU, since `on`. Only with `Sharing::COUNTS_TIMES`.
pub fn together_so_far() -> u64 {
    all_cpus(|own| &own.together)
}

/// Whether this CPU halts for want of work.
pub fn halts(cpu: usize) -> bool {
    halts_since(cpu).is_some()
}

/// And since when, by its own clock.
pub fn halts_since(cpu: usize) -> Option<u64> {
    let own = &CPUS[cpu].tasks;
    let began = own.halt_began.load(Acquire);
    (began > own.halt_ended.load(Acquire)).then_some(began)
}

/// How long this CPU has halted for want of work since `on`, in steps of the time stamp counter, with the halt
/// that goes on.
pub fn halted(cpu: usize) -> u64 {
    match CPUS[cpu].tasks.halted.load(Relaxed) {
        halts if halts & HALTS != 0 => cpu::now().saturating_sub(halts & !HALTS),
        halted => halted,
    }
}

/// Whether it does, and neither a message nor its timer is about to end that. Then what it should do is lost, and
/// not late. No time that somebody has waited decides here:
/// - Nobody has called it since it looked for work before this halt. One that is on its way was counted before.
/// - Or all messages to it were taken, and the halt goes on. Then they came between that look and the `hlt`.
/// - Its timer is not due. One that is due and has not come ends the halt as soon as the CPU runs.
///
/// In the other direction a CPU that is awake again must not look like one that halts. Its handlers note the end
/// of the halt first, and only then that the message was seen or that the timer has come. This reads in
/// the opposite order: first those two, then whether the same halt still goes on. So if it finds them, it
/// finds the end as well. Who asks has to know that whoever had to call this CPU has done so.
pub fn halts_uncalled(cpu: usize) -> bool {
    let cpu = &CPUS[cpu];
    let halt = || halts_since(cpu.number());
    let first = halt();
    let calls = cpu.calls.load(Acquire);
    let nobody_called = cpu.tasks.calls_before.load(Acquire) == calls;
    let all_have_come = cpu.calls_seen.load(Acquire) == calls;
    let timer = cpu.timer_set.load(Acquire);
    let is_timer_due = timer != 0 && timer <= cpu::now();
    first.is_some() && (nobody_called || all_have_come) && !is_timer_due && halt() == first
}

/// Every handler that can end a halt calls this first, with the address at which it came. The CPU notes the
/// end itself too, but some instructions later, and the machine underneath can take it away in between.
pub fn interrupt_came(rip: u64) {
    if cpu::has_ended_halt(rip) {
        cpu::this().tasks.halt_ends();
    }
}

/// Whether a CPU has this task.
pub fn runs(task: usize) -> bool {
    CPUS.iter()
        .any(|cpu| cpu.tasks.running.load(Acquire) == task)
}

/// Where this task runs, or ran last.
pub fn cpu_of(task: usize) -> usize {
    OF_TASKS[task].cpu.load(Relaxed)
}

/// For a report: what each CPU waits for that takes part, and where each task is. The library is only asked
/// if all other CPUs have stopped.
pub fn print(have_stopped: bool) {
    if STARTED.load(Relaxed) == 0 {
        return;
    }
    let now = cpu::now();
    // From now on, or 0 for never.
    let in_us = |time: u64| match time {
        0 | u64::MAX => 0,
        time if time < now => -(apic::to_us(now - time) as i64),
        time => apic::to_us(time - now) as i64,
    };
    for cpu in &CPUS[..TAKE_PART.load(Relaxed)] {
        let [waits, in_service, count] = cpu.controller.each_ref().map(|word| word.load(Relaxed));
        println!(
            "CPU_STATE {} halted={} halts={} timer_set_in_us={} next_interrupt_in_us={} ends_in_us={} \
             timer_count_left={count} waits_timer={} waits_message={} in_service={in_service:#b} \
             sent={} received={} calls={} calls_seen={} calls_before_the_halt={} timers={}",
            cpu.number(),
            halts(cpu.number()),
            cpu.tasks.halts.load(Relaxed),
            in_us(cpu.timer_set.load(Relaxed)),
            in_us(cpu.tasks.next_interrupt.load(Relaxed)),
            in_us(cpu.deadline.load(Relaxed)),
            waits & 1,
            waits >> 1,
            cpu.sent.load(Relaxed),
            cpu.received.load(Relaxed),
            cpu.calls.load(Relaxed),
            cpu.calls_seen.load(Relaxed),
            cpu.tasks.calls_before.load(Relaxed),
            cpu.timers.load(Relaxed),
        );
    }
    // SAFETY: written before the tasks started. No other CPU writes it now.
    let place = unsafe { *PLACE.0.get() }.filter(|_| have_stopped);
    for (number, task) in OF_TASKS[..STARTED.load(Relaxed)].iter().enumerate() {
        let on = CPUS
            .iter()
            .any(|cpu| cpu.tasks.running.load(Relaxed) == number);
        let state = match (task.has_ended.load(Acquire), on) {
            (true, _) => "ended",
            (_, true) => "runs",
            _ => "does_not_run",
        };
        print!(
            "TASK {number} {state} cpu={} turns={} moves={} cuts={}",
            task.cpu.load(Relaxed),
            task.turns.load(Relaxed),
            task.moves.load(Relaxed),
            task.cuts.load(Relaxed),
        );
        if let Some(place) = place {
            print!(" place={:?}", place(number));
        }
        // SAFETY: null, or from a reference that is good for ever.
        let lost_at = unsafe { task.lost_at.load(Relaxed).as_ref() };
        if let (Some(at), false) = (lost_at, state == "ended") {
            let how = LOST_BY[task.lost_by.load(Relaxed)];
            print!(" lost_cpu_by={how}");
            if how != "cut_off" {
                print!(" at={at}");
            }
        }
        println!();
    }
}
