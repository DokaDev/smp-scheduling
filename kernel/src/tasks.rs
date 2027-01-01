// SPDX-License-Identifier: GPL-2.0-or-later
//! The tasks: who is next comes from the queue, this makes the CPU follow.
//!
//! A CPU that has nothing to do is on its own main stack and halts there. That is not a task: it never
//! lies in a queue, so no other CPU can get it, and it is always there for a CPU whose task has ended or
//! waits.
//!
//! From the question who is next until the CPU has said that it has left the old stack, interrupts are
//! off. One that comes meanwhile waits, and then cuts off the next task.

use core::cell::UnsafeCell;
use core::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};

use crate::cpu::{self, CPUS, Cpu, InterruptsOff, Wait};
use crate::queue::{Next, Queue};
use crate::stacks::Stack;
use crate::switch::{first, switch};
use crate::{apic, run};

pub const TASKS: usize = 32;

/// In the place of the number of a task: the main stack of the CPU.
const MAIN: usize = TASKS;

/// Of a CPU. Only the CPU itself writes here, with interrupts off.
pub struct Own {
    /// Whose stack it is on, and whose it was on before the last switch.
    running: AtomicUsize,
    before: AtomicUsize,
    /// Where the main stack goes on.
    main: AtomicU64,
    /// When the turn of the task is over.
    turn_ends: AtomicU64,
}

impl Own {
    pub const fn new() -> Self {
        Own {
            running: AtomicUsize::new(MAIN),
            before: AtomicUsize::new(MAIN),
            main: AtomicU64::new(0),
            turn_ends: AtomicU64::new(0),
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
    /// Turns that the timer has ended.
    cuts: AtomicU64,
    has_ended: AtomicBool,
}

static OF_TASKS: [Task; TASKS] = [const {
    Task {
        stack_pointer: AtomicU64::new(0),
        cpu: AtomicUsize::new(0),
        turns: AtomicU64::new(0),
        moves: AtomicU64::new(0),
        cuts: AtomicU64::new(0),
        has_ended: AtomicBool::new(false),
    }
}; TASKS];

static QUEUE: Queue = Queue::new();

/// What all tasks do, with their numbers. A task ends when it returns.
type Work = dyn Fn(usize) + Sync;

struct Current(UnsafeCell<Option<*const Work>>);

// SAFETY: the first CPU writes it while there are no tasks, and the tasks read it.
unsafe impl Sync for Current {}

static WORK: Current = Current(UnsafeCell::new(None));

/// How many tasks there were at the start, and how many have not ended.
static STARTED: AtomicUsize = AtomicUsize::new(0);
static LEFT: AtomicUsize = AtomicUsize::new(0);
/// The length of a turn in steps of the time stamp counter.
static TURN: AtomicU64 = AtomicU64::new(0);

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
}

fn add_one(counter: &AtomicU64) {
    counter.store(counter.load(Relaxed) + 1, Relaxed);
}

/// Starts tasks with the numbers from 0 on, and lets the first `cpus` CPUs run them until all have
/// ended. If that takes longer than the limit the machine ends, and the report says where each task is.
///
/// Called by the first CPU, with interrupts off.
pub fn on(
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
    TURN.store(turn, Relaxed);
    // Whoever has halted at the end of the last run may not take part in this one.
    QUEUE.take_halted();
    STARTED.store(tasks, Relaxed);
    LEFT.store(tasks, Relaxed);
    for (number, task) in OF_TASKS[..tasks].iter().enumerate() {
        // SAFETY: the last task with this number has ended, and its CPU has left the stack, or it would
        // not be back.
        let stack_pointer = unsafe { first(Stack::Task(number), first_turn) };
        task.stack_pointer.store(stack_pointer, Relaxed);
        for counter in [&task.turns, &task.moves, &task.cuts] {
            counter.store(0, Relaxed);
        }
        task.has_ended.store(false, Relaxed);
        QUEUE.add(number);
    }
    const ALL: [usize; cpu::MOST] = {
        let mut all = [0; cpu::MOST];
        let mut number = 0;
        while number < all.len() {
            all[number] = number;
            number += 1;
        }
        all
    };
    run::on(&ALL[..cpus], name, limit_us, &|_| until_all_ended());
    STARTED.store(0, Relaxed);

    let tasks = &OF_TASKS[..tasks];
    let sum = |of: fn(&Task) -> &AtomicU64| tasks.iter().map(|task| of(task).load(Relaxed)).sum();
    Ran {
        ended: tasks
            .iter()
            .filter(|task| task.has_ended.load(Relaxed))
            .count(),
        turns: sum(|task| &task.turns),
        moves: sum(|task| &task.moves),
        cuts: sum(|task| &task.cuts),
        least_moves: tasks
            .iter()
            .map(|task| task.moves.load(Relaxed))
            .min()
            .unwrap_or(0),
    }
}

/// What a CPU does on its main stack while there are tasks.
fn until_all_ended() {
    let own = cpu::this();
    cpu::interrupts_off();
    loop {
        // Comes back when there is nothing to do. The queue has noted that before this looks whether all
        // have ended, and the last task looks for who is noted after it has said that it ends.
        change(Why::HasNone);
        if LEFT.load(Acquire) == 0 {
            break;
        }
        own.waits(Wait::Work, 0);
        cpu::halt_until_interrupt();
        own.waits(Wait::Nothing, 0);
    }
    cpu::interrupts_on();
}

/// Why a CPU asks who is next.
#[derive(Clone, Copy, PartialEq)]
enum Why {
    /// It is on its main stack.
    HasNone,
    /// The task could go on.
    GivesUp,
    CutOff,
    Ended,
}

/// Gives the CPU to the next task, or to the main stack if there is none. Comes back when the caller has
/// its next turn, perhaps on another CPU: what was asked of the CPU before this does not hold after it.
fn change(why: Why) {
    // SAFETY: both go to `switch`, as they are.
    unsafe { change_by(why, |save, load| switch(save, load)) };
}

/// # Safety
/// `call` passes both to `switch`, once.
#[inline(always)]
unsafe fn change_by(why: Why, call: impl FnOnce(*mut u64, u64)) {
    let _off = InterruptsOff::new();
    let cpu = cpu::this();
    let own = &cpu.tasks;
    let from = own.running.load(Relaxed);
    let ready = matches!(why, Why::GivesUp | Why::CutOff).then_some(from);
    let to = match QUEUE.next(cpu.number(), ready) {
        Next::Run(task) => task,
        Next::Halt => MAIN,
    };
    if to != MAIN {
        start_turn(cpu, to);
    }
    if to == from {
        return;
    }
    if why == Why::CutOff {
        add_one(&OF_TASKS[from].cuts);
    }
    own.running.store(to, Relaxed);
    own.before.store(from, Relaxed);
    let stack_pointer = |of: usize| match of {
        MAIN => &own.main,
        task => &OF_TASKS[task].stack_pointer,
    };
    // What `switch` asks for holds: the queue gives a task to one CPU at a time, after the last one has
    // left its stack, and the main stack belongs to this CPU. Whoever is not running waits in this
    // function, or is new.
    call(
        stack_pointer(from).as_ptr(),
        stack_pointer(to).load(Relaxed),
    );
    arrive();
}

/// The first thing on every stack after a switch to it: the CPU has left the other one.
fn arrive() {
    match cpu::this().tasks.before.load(Relaxed) {
        MAIN => {}
        task => QUEUE.left(task),
    }
}

fn start_turn(cpu: &Cpu, task: usize) {
    let ends = cpu::now().saturating_add(TURN.load(Relaxed));
    cpu.tasks.turn_ends.store(ends, Relaxed);
    timer_at_the_latest(cpu, ends);
    let number = cpu.number();
    let task = &OF_TASKS[task];
    if task.turns.load(Relaxed) > 0 && task.cpu.load(Relaxed) != number {
        add_one(&task.moves);
    }
    task.cpu.store(number, Relaxed);
    add_one(&task.turns);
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

/// In the interrupt of the timer, after its end was told to the controller: the next task runs outside of
/// this interrupt.
pub fn timer(now: u64) {
    let cpu = cpu::this();
    if cpu.tasks.running.load(Relaxed) == MAIN {
        timer_at_the_latest(cpu, u64::MAX);
        return;
    }
    let ends = cpu.tasks.turn_ends.load(Relaxed);
    if now < ends {
        timer_at_the_latest(cpu, ends);
    } else {
        change(Why::CutOff);
    }
}

/// Where a new task begins, with interrupts off.
extern "C" fn first_turn() -> ! {
    arrive();
    let task = cpu::this().tasks.running.load(Relaxed);
    // SAFETY: written before this task was started, and not again before it has ended.
    let work = unsafe { *WORK.0.get() }.expect("work for a task");
    cpu::interrupts_on();
    // SAFETY: `on` keeps the reference until all tasks have ended.
    unsafe { (*work)(task) };

    cpu::interrupts_off();
    OF_TASKS[task].has_ended.store(true, Release);
    if LEFT.fetch_sub(1, AcqRel) == 1 {
        call(QUEUE.take_halted());
    }
    change(Why::Ended);
    unreachable!("a task that ended has the CPU")
}

/// Each CPU whose bit is set looks again whether there is something to do.
fn call(cpus: usize) {
    (0..cpu::MOST)
        .filter(|cpu| cpus & 1 << cpu != 0)
        .for_each(apic::call_one);
}

/// The next task has its turn, and this one is behind all that are ready.
pub fn give_up() {
    change(Why::GivesUp);
}

/// The same for a try that looks at the registers directly before and after the switch: what this
/// function keeps on the stack for its caller would hide a mistake in there. `call` is not called if the
/// caller goes on at once.
///
/// # Safety
/// `call` passes both to `switch`, once.
pub unsafe fn give_up_by(call: impl FnOnce(*mut u64, u64)) {
    // SAFETY: the caller answers for it.
    unsafe { change_by(Why::GivesUp, call) };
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
            _ => "ready",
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
