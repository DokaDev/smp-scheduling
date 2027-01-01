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

use core::cell::UnsafeCell;
use core::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};

use smp_locks::memory::Real;
use smp_locks::read_first::ReadFirst;
use smp_scheduling::way::{NotesTooLate, OneQueue, Way};
use smp_scheduling::{Calls, Here, Next, Scheduler, Why};

use crate::cpu::{self, CPUS, Cpu, InterruptsOff, MOST, Wait};
use crate::exceptions::{interrupt_entry, set_handler};
use crate::stacks::Stack;
use crate::switch::{first, switch};
use crate::{apic, run};

pub const TASKS: usize = 32;

/// In the place of the number of a task: the main stack of the CPU.
const MAIN: usize = TASKS;

/// Of the queues. One that does not keep the order: with a lock that does, all wait for a CPU that the
/// machine underneath has taken away.
pub type QueueLock = ReadFirst<Real>;

/// This CPU in the library.
pub type Me<'a, W> = Here<'a, Real, QueueLock, W, MOST, TASKS>;

/// A way to share the tasks, with the queues that belong to it: each has its own, so that the library is
/// not asked at run time which one it is.
pub trait Sharing: Way + Sized {
    fn all() -> &'static Scheduler<Real, QueueLock, Self, MOST, TASKS>;
}

macro_rules! sharing {
    ($($way:ty),+) => {
        $(impl Sharing for $way {
            #[inline(always)]
            fn all() -> &'static Scheduler<Real, QueueLock, Self, MOST, TASKS> {
                static ALL: Scheduler<Real, QueueLock, $way, MOST, TASKS> = Scheduler::NEW;
                &ALL
            }
        })+
    };
}

sharing!(OneQueue, NotesTooLate);

/// Of a CPU. Only the CPU itself writes here, with interrupts off.
pub struct Own {
    /// Whose stack it is on.
    running: AtomicUsize,
    /// Where the main stack goes on.
    main: AtomicU64,
    /// When the turn of the task began.
    began: AtomicU64,
    halts: AtomicU64,
    /// How often a turn was over and the task went on, although more tasks were there than CPUs.
    went_on: AtomicU64,
}

impl Own {
    pub const fn new() -> Self {
        Own {
            running: AtomicUsize::new(MAIN),
            main: AtomicU64::new(0),
            began: AtomicU64::new(0),
            halts: AtomicU64::new(0),
            went_on: AtomicU64::new(0),
        }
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
    /// Turns on another CPU than the one before.
    moves: AtomicU64,
    /// Turns that the timer has ended, and the shortest of them.
    cuts: AtomicU64,
    shortest_cut: AtomicU64,
    has_ended: AtomicBool,
}

static OF_TASKS: [Task; TASKS] = [const {
    Task {
        stack_pointer: AtomicU64::new(0),
        cpu: AtomicUsize::new(0),
        turns: AtomicU64::new(0),
        moves: AtomicU64::new(0),
        cuts: AtomicU64::new(0),
        shortest_cut: AtomicU64::new(0),
        has_ended: AtomicBool::new(false),
    }
}; TASKS];

/// What all tasks do, with their numbers. A task ends when it returns.
type Work = dyn Fn(usize) + Sync;

struct Current(UnsafeCell<Option<*const Work>>);

// SAFETY: the first CPU writes it while there are no tasks, and the tasks read it.
unsafe impl Sync for Current {}

static WORK: Current = Current(UnsafeCell::new(None));

/// How many CPUs take part, how many tasks there were at the start, and how many have not ended.
static TAKE_PART: AtomicUsize = AtomicUsize::new(0);
static STARTED: AtomicUsize = AtomicUsize::new(0);
static LEFT: AtomicUsize = AtomicUsize::new(0);

/// A turn that does not end before the task gives up.
pub const NO_END: u64 = u64::MAX;

/// Of all tasks together.
pub struct Ran {
    pub ended: usize,
    pub turns: u64,
    pub moves: u64,
    pub cuts: u64,
    /// The fewest moves of a task.
    pub least_moves: u64,
    /// Of the turns that the timer has ended, whether one was shorter than a turn.
    pub cut_too_early: bool,
    /// How often a CPU has halted.
    pub halts: u64,
    /// How often a turn was over and the task went on, although more tasks were there than CPUs.
    pub went_on: u64,
}

fn add_one(counter: &AtomicU64) {
    counter.store(counter.load(Relaxed) + 1, Relaxed);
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
    // SAFETY: there are no tasks now. The other lifetime is that of this call: it does not return before
    // all tasks have ended.
    unsafe {
        *WORK.0.get() = Some(core::mem::transmute::<
            *const (dyn Fn(usize) + Sync + '_),
            *const Work,
        >(work));
    }
    let turn = match turn_us {
        NO_END => NO_END,
        us => apic::from_us(us),
    };
    W::all().set_turn(turn as usize);
    TAKE_PART.store(cpus, Relaxed);
    STARTED.store(tasks, Relaxed);
    LEFT.store(tasks, Relaxed);
    for cpu in &CPUS {
        cpu.tasks.halts.store(0, Relaxed);
        cpu.tasks.went_on.store(0, Relaxed);
    }
    for (number, task) in OF_TASKS[..tasks].iter().enumerate() {
        act::<W>(|me| {
            assert!(me.claim(number), "task {number} has not ended");
            // SAFETY: the number was free, so the CPU has left the stack for good.
            let stack_pointer = unsafe { first(Stack::Task(number), first_turn::<W>) };
            task.stack_pointer.store(stack_pointer, Relaxed);
            for counter in [&task.turns, &task.moves, &task.cuts] {
                counter.store(0, Relaxed);
            }
            task.shortest_cut.store(u64::MAX, Relaxed);
            task.has_ended.store(false, Relaxed);
            let calls = me.start(number, number % cpus);
            assert!(calls.is_empty(), "a CPU has halted before the start");
            calls
        });
    }
    set_handler(apic::TIMER, timer_entry::<W>);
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

    let tasks = &OF_TASKS[..tasks];
    let all = |of: fn(&Task) -> &AtomicU64| tasks.iter().map(move |task| of(task).load(Relaxed));
    Ran {
        ended: tasks
            .iter()
            .filter(|task| task.has_ended.load(Relaxed))
            .count(),
        turns: all(|task| &task.turns).sum(),
        moves: all(|task| &task.moves).sum(),
        cuts: all(|task| &task.cuts).sum(),
        least_moves: all(|task| &task.moves).min().unwrap_or(0),
        cut_too_early: all(|task| &task.shortest_cut).any(|cut| cut < turn),
        halts: CPUS.iter().map(|cpu| cpu.tasks.halts.load(Relaxed)).sum(),
        went_on: CPUS.iter().map(|cpu| cpu.tasks.went_on.load(Relaxed)).sum(),
    }
}

/// What a CPU does on its main stack while there are tasks.
fn until_all_ended<W: Sharing>() {
    let own = cpu::this();
    cpu::interrupts_off();
    loop {
        // Comes back when there is nothing to do.
        change::<W>(Why::Idle, false);
        // Before the halt with interrupts off: the last task calls all CPUs after it has counted itself.
        if LEFT.load(Acquire) == 0 {
            break;
        }
        let mut halts = false;
        act::<W>(|me| {
            halts = me.about_to_halt();
            timer_at_the_latest(own, due(me));
            Calls::NOBODY
        });
        if halts {
            add_one(&own.tasks.halts);
            own.waits(Wait::Work, 0);
            cpu::halt_until_interrupt();
            own.waits(Wait::Nothing, 0);
        }
    }
    cpu::interrupts_on();
}

/// Asks the library something, or tells it what has happened, and sends the messages that come out. No
/// other call to it in between.
pub fn act<W: Sharing>(what: impl FnOnce(&Me<'_, W>) -> Calls) {
    let _off = InterruptsOff::new();
    // SAFETY: interrupts are off, so this stays the CPU, and whoever else uses it here is done before or
    // begins afterwards. The queues are static. `change` and `arrive` see to it that `left` comes first
    // after a switch.
    let me = unsafe { W::all().here(cpu::this().number()) };
    what(&me).for_each(apic::call_one);
}

/// Gives the CPU to the next task, or to the main stack if there is none. Comes back when the caller has
/// its next turn, perhaps on another CPU: what was asked of the CPU before this does not hold after it.
fn change<W: Sharing>(why: Why, cut: bool) {
    // SAFETY: both go to `switch`, as they are.
    unsafe { change_by::<W>(why, cut, |save, load| switch(save, load)) };
}

/// # Safety
/// `call` passes both to `switch`, once.
#[inline(always)]
unsafe fn change_by<W: Sharing>(why: Why, cut: bool, call: impl FnOnce(*mut u64, u64)) {
    let _off = InterruptsOff::new();
    let cpu = cpu::this();
    let own = &cpu.tasks;
    let now = cpu::now();
    let mut next = Next::Same;
    act::<W>(|me| {
        next = me.next(why, now as usize);
        timer_at_the_latest(cpu, due(me));
        Calls::NOBODY
    });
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
    if cut {
        let task = &OF_TASKS[from];
        let length = now - own.began.load(Relaxed);
        add_one(&task.cuts);
        task.shortest_cut
            .store(task.shortest_cut.load(Relaxed).min(length), Relaxed);
    }
    if to != MAIN {
        start_turn(cpu, to, now);
    }
    own.running.store(to, Relaxed);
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
    act::<W>(|me| me.left());
}

fn start_turn(cpu: &Cpu, task: usize, now: u64) {
    cpu.tasks.began.store(now, Relaxed);
    let number = cpu.number();
    let task = &OF_TASKS[task];
    if task.turns.load(Relaxed) > 0 && task.cpu.load(Relaxed) != number {
        add_one(&task.moves);
    }
    task.cpu.store(number, Relaxed);
    add_one(&task.turns);
}

fn due<W: Sharing>(me: &Me<'_, W>) -> u64 {
    me.due().map_or(u64::MAX, |time| time as u64)
}

/// Setting the timer leaves the virtual machine. So one that comes too early stays as it is, and `timer`
/// looks at the time.
fn timer_at_the_latest(cpu: &Cpu, time: u64) {
    let time = time.min(cpu.deadline.load(Relaxed));
    let set = cpu.timer_set.load(Relaxed);
    if set == 0 || set > time {
        apic::set_timer(time);
    }
}

interrupt_entry!(timer_entry<W: Sharing>, timer::<W>);

/// The end of the interrupt was told to the controller before the switch: the next task runs outside of
/// this interrupt.
extern "C" fn timer<W: Sharing>(rip: u64) {
    let Some((now, _)) = apic::timer_came(rip) else {
        return;
    };
    let mut over = false;
    act::<W>(|me| {
        let timer = me.timer(now as usize);
        over = timer.over;
        if !over {
            timer_at_the_latest(cpu::this(), due(me));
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
        call_all_others();
    }
    change::<W>(Why::Ends, false);
    unreachable!("a task that ended has the CPU")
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
pub fn give_up<W: Sharing>() {
    change::<W>(Why::GivesUp, false);
}

/// Comes back after the next `wake` for this task, or at once if there was one since the last sleep.
pub fn sleep<W: Sharing>() {
    change::<W>(Why::Sleeps, false);
}

pub fn wake<W: Sharing>(task: usize) {
    act::<W>(|me| me.wake(task));
}

/// The same as `give_up` for a try that looks at the registers directly before and after the switch: what
/// this function keeps on the stack for its caller would hide a mistake in there. `call` is not called if
/// the caller goes on at once.
///
/// # Safety
/// `call` passes both to `switch`, once.
pub unsafe fn give_up_by<W: Sharing>(call: impl FnOnce(*mut u64, u64)) {
    // SAFETY: the caller answers for it.
    unsafe { change_by::<W>(Why::GivesUp, false, call) };
}

/// How often the timer has ended a turn of this task since `on`.
pub fn cuts_of(task: usize) -> u64 {
    OF_TASKS[task].cuts.load(Relaxed)
}

/// For a report: where each task is. All other CPUs have stopped.
pub fn print() {
    for (number, task) in OF_TASKS[..STARTED.load(Relaxed)].iter().enumerate() {
        let on = CPUS
            .iter()
            .any(|cpu| cpu.tasks.running.load(Relaxed) == number);
        let state = match (task.has_ended.load(Acquire), on) {
            (true, _) => "ended",
            (_, true) => "runs",
            _ => "does_not_run",
        };
        println!(
            "TASK {number} {state} cpu={} turns={} moves={} cuts={}",
            task.cpu.load(Relaxed),
            task.turns.load(Relaxed),
            task.moves.load(Relaxed),
            task.cuts.load(Relaxed),
        );
    }
}
