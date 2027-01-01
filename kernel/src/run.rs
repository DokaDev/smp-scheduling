// SPDX-License-Identifier: GPL-2.0-or-later
//! Lets several CPUs do something at the same moment, and waits until all are back.
//!
//! The first CPU always takes part in the waiting. Every CPU that takes part has set its own timer to
//! the end of the time, so one that hangs with interrupts on reports itself, and one that hangs with
//! interrupts off is reported by the others.

use core::cell::UnsafeCell;
use core::sync::atomic::{
    AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};

use crate::cpu::{self, CPUS, Cpu, Wait};
use crate::{apic, wake};

/// What a CPU does, with its place: 0 up to the number of CPUs that take part.
type Task = dyn Fn(usize) + Sync;

#[derive(Clone, Copy)]
struct Run {
    name: &'static str,
    count: usize,
    limit_us: u64,
    task: *const Task,
}

struct Current(UnsafeCell<Option<Run>>);

// SAFETY: the first CPU writes it while nobody is called, and the others read it after they have seen
// that they are.
unsafe impl Sync for Current {}

static CURRENT: Current = Current(UnsafeCell::new(None));
/// How many of them have begun, and how many are done.
static READY: AtomicUsize = AtomicUsize::new(0);
static BACK: AtomicUsize = AtomicUsize::new(0);

/// For the report, if a try has a CPU that waits for others in rounds: the number of the round, and how
/// often it has looked in there. One that is only slow has looked a few times, one that waits for good
/// has looked for seconds. In a line of its own, as it is written in a loop.
#[repr(align(128))]
struct Looks(AtomicU64);
static LOOKS: Looks = Looks(AtomicU64::new(0));

/// Only one CPU of a run calls this.
pub fn looked(round: u64, looks: u32) {
    LOOKS.0.store(round << 32 | u64::from(looks), Relaxed);
}

pub fn looks() -> (u64, u32) {
    let looks = LOOKS.0.load(Relaxed);
    (looks >> 32, looks as u32)
}

pub fn ready() -> usize {
    READY.load(Acquire)
}

pub fn back() -> usize {
    BACK.load(Acquire)
}

pub fn name() -> &'static str {
    // SAFETY: for the report of a CPU that takes part, so the first CPU does not write it now.
    unsafe { *CURRENT.0.get() }.map_or("none", |run| run.name)
}

/// Runs `task` on the CPUs with these numbers. They begin when the last one has come. If one is not
/// back within the limit the machine ends, and the report says which.
///
/// Called by the first CPU, which can be one of them, with interrupts off.
pub fn on(cpus: &[usize], name: &'static str, limit_us: u64, task: &(dyn Fn(usize) + Sync)) {
    let own = cpu::this();
    assert!(own.number() == 0, "only the first CPU starts a run");
    assert!(
        cpus.iter().all(|cpu| *cpu < wake::there()),
        "{name}: not so many CPUs"
    );
    READY.store(0, Relaxed);
    BACK.store(0, Relaxed);
    LOOKS.0.store(0, Relaxed);
    // SAFETY: nobody is called now, see below. The other lifetime is that of this call: it does not
    // return before all CPUs are done with it.
    unsafe {
        *CURRENT.0.get() = Some(Run {
            name,
            count: cpus.len(),
            limit_us,
            task: core::mem::transmute::<*const (dyn Fn(usize) + Sync + '_), *const Task>(task),
        });
    }
    // The others begin a little later than this, so theirs is over later than that of the first CPU.
    set_deadline(own, limit_us);
    let mut place_of_first = None;
    for (place, cpu) in cpus.iter().enumerate() {
        if *cpu == 0 {
            place_of_first = Some(place);
            continue;
        }
        CPUS[*cpu].called.store(place + 1, Release);
        apic::call_one(*cpu);
    }
    cpu::interrupts_on();
    if let Some(place) = place_of_first {
        perform(own, place);
    }
    own.waits(Wait::Back, cpus.len() as u64);
    while BACK.load(Acquire) != cpus.len() {
        core::hint::spin_loop();
    }
    own.waits(Wait::Nothing, 0);
    cpu::interrupts_off();
    clear_deadline(own);
}

fn set_deadline(own: &Cpu, limit_us: u64) {
    let deadline = cpu::now() + apic::from_us(limit_us);
    own.deadline.store(deadline, Relaxed);
    apic::set_timer(deadline);
}

fn clear_deadline(own: &Cpu) {
    own.deadline.store(0, Relaxed);
    apic::stop_timer();
}

fn perform(own: &Cpu, place: usize) {
    // SAFETY: written before this CPU was called, and not again before it is back.
    let run = unsafe { *CURRENT.0.get() }.expect("called for something");
    READY.fetch_add(1, AcqRel);
    own.waits(Wait::Start, run.count as u64);
    while READY.load(Acquire) != run.count {
        core::hint::spin_loop();
    }
    own.waits(Wait::Nothing, 0);
    // SAFETY: `on` keeps the reference until this CPU is back.
    unsafe { (*run.task)(place) };
    BACK.fetch_add(1, AcqRel);
}

/// What the other CPUs do all the time: halt until they are called.
pub fn wait_for_calls() -> ! {
    let own = cpu::this();
    loop {
        cpu::sleep_until(|| own.called.load(Acquire) != 0);
        let place = own.called.swap(0, Relaxed) - 1;
        // SAFETY: as in `perform`.
        let run = unsafe { *CURRENT.0.get() }.expect("called for something");
        set_deadline(own, run.limit_us);
        cpu::interrupts_on();
        perform(own, place);
        cpu::interrupts_off();
        clear_deadline(own);
    }
}
