// SPDX-License-Identifier: GPL-2.0-or-later
//! What each CPU has for itself, reached through the base of `gs`, and registers of the CPU.

use core::arch::x86_64::{__cpuid, _rdtsc};
use core::arch::{asm, naked_asm};
use core::cell::UnsafeCell;
use core::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

use crate::tasks;

/// The kernel has room for so many. Others that are there are counted and stopped.
pub const MOST: usize = 8;

/// What a CPU waits for, for the report if it does so for too long.
#[derive(Clone, Copy)]
#[repr(usize)]
pub enum Wait {
    Nothing,
    /// The interrupt of its own timer.
    Timer,
    /// The others that take part in the same run.
    Start,
    /// The end of a run on the other CPUs.
    Back,
    /// Work, halted: no task is ready.
    Work,
}

const WAITS: [&str; 5] = ["nothing", "timer", "start", "back", "work"];

/// Registers that have to be the same on every CPU, since all use the same tables and memory.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct State {
    pub cr0: u64,
    pub cr3: u64,
    pub cr4: u64,
    pub efer: u64,
    pub pat: u64,
}

/// A page for each, so that no CPU has a line of the cache in common with another one.
#[repr(C, align(4096))]
pub struct Cpu {
    /// Address of this, for `this`. The first word, at `gs:0`.
    own: AtomicU64,
    /// How many reports this CPU has begun: more than one if the report itself went wrong. The entries
    /// of the exceptions count here.
    pub reports: AtomicU32,
    pub number: AtomicU32,
    /// The number that other CPUs call it by.
    pub id: AtomicU32,
    waits_for: AtomicUsize,
    waits_at: AtomicU64,

    state: UnsafeCell<State>,
    /// When its timer came last, and when the run it takes part in has to be over. 0 for never.
    pub timer_came: AtomicU64,
    pub deadline: AtomicU64,
    /// What its timer is set to. 0 if it has come since.
    pub timer_set: AtomicU64,
    /// How long that was then, and how often it came sooner.
    pub timer_steps: AtomicU64,
    pub timers_early: AtomicU64,
    /// How often it has set it.
    pub timers_set: AtomicU64,
    /// How often its timer came, how often before `counted_since`, and how often in a row it was set to a
    /// time that had passed.
    pub timers: AtomicU64,
    pub timers_before: AtomicU64,
    pub counted_since: AtomicU64,
    pub set_too_late: AtomicU64,
    pub most_too_late: AtomicU64,
    /// How late its timer came at most, if the time had not passed when it was set. See `apic::latest_timer`.
    pub timer_late: AtomicU64,
    /// How late all of these together came, and how many they were.
    pub timers_late: AtomicU64,
    pub timers_in_time: AtomicU64,
    /// How often others have called it, which they count before they send the message, and how often of that
    /// it has seen. Two messages can become one.
    pub calls: AtomicU64,
    pub calls_seen: AtomicU64,
    /// How many messages it has sent, and how many have come.
    pub sent: AtomicU64,
    pub received: AtomicU64,
    /// Of its interrupt controller, when it stopped for a report: see `apic::note_state`.
    pub controller: [AtomicU64; 3],
    /// How long it has slept when it had set its timer to 1 ms, the shortest of three times.
    pub slept: AtomicU64,
    /// See `apic::ratio_off`.
    pub ratio_off: AtomicU64,
    /// Its place in the run it is called for, plus 1. 0 if it is not called.
    pub called: AtomicUsize,
    /// Which task it runs.
    pub tasks: tasks::Own,

    /// It does nothing any more, and its report, if there is one, is whole.
    pub stopped: AtomicBool,
    /// Where it was cut off to be stopped.
    pub stopped_at: AtomicU64,
    pub stopped_on: AtomicU64,
    /// Its exception was the one that the run is made for.
    pub expected: AtomicBool,
    pub text: UnsafeCell<Text>,
}

pub struct Text {
    pub bytes: [u8; 2048],
    pub length: usize,
}

// SAFETY: `state` is written by its own CPU before it counts itself as there, and only read after that.
// `text` is written by its own CPU before it sets `stopped`, and read by another one after that.
unsafe impl Sync for Cpu {}

pub static CPUS: [Cpu; MOST] = [const { Cpu::new() }; MOST];

impl Cpu {
    const fn new() -> Self {
        Cpu {
            own: AtomicU64::new(0),
            reports: AtomicU32::new(0),
            number: AtomicU32::new(0),
            id: AtomicU32::new(0),
            waits_for: AtomicUsize::new(0),
            waits_at: AtomicU64::new(0),
            state: UnsafeCell::new(State {
                cr0: 0,
                cr3: 0,
                cr4: 0,
                efer: 0,
                pat: 0,
            }),
            timer_came: AtomicU64::new(0),
            deadline: AtomicU64::new(0),
            timer_set: AtomicU64::new(0),
            timer_steps: AtomicU64::new(0),
            timers_early: AtomicU64::new(0),
            timers_set: AtomicU64::new(0),
            timers: AtomicU64::new(0),
            timers_before: AtomicU64::new(0),
            counted_since: AtomicU64::new(0),
            set_too_late: AtomicU64::new(0),
            most_too_late: AtomicU64::new(0),
            timer_late: AtomicU64::new(0),
            timers_late: AtomicU64::new(0),
            timers_in_time: AtomicU64::new(0),
            calls: AtomicU64::new(0),
            calls_seen: AtomicU64::new(0),
            sent: AtomicU64::new(0),
            received: AtomicU64::new(0),
            controller: [const { AtomicU64::new(0) }; 3],
            slept: AtomicU64::new(0),
            ratio_off: AtomicU64::new(0),
            called: AtomicUsize::new(0),
            tasks: tasks::Own::new(),
            stopped: AtomicBool::new(false),
            stopped_at: AtomicU64::new(0),
            stopped_on: AtomicU64::new(0),
            expected: AtomicBool::new(false),
            text: UnsafeCell::new(Text {
                bytes: [0; 2048],
                length: 0,
            }),
        }
    }

    pub fn number(&self) -> usize {
        self.number.load(Relaxed) as usize
    }

    /// `at` is an address or a number that says more. Until the next call.
    pub fn waits(&self, what: Wait, at: u64) {
        self.waits_at.store(at, Relaxed);
        self.waits_for.store(what as usize, Release);
    }

    pub fn waits_for(&self) -> (&'static str, u64) {
        let what = self.waits_for.load(Acquire);
        (WAITS[what], self.waits_at.load(Relaxed))
    }

    /// Of a CPU that has counted itself as there.
    pub fn state(&self) -> State {
        // SAFETY: it does not write it again.
        unsafe { *self.state.get() }
    }
}

/// Offset of `reports`, for the entries of the exceptions.
pub const REPORTS: usize = core::mem::offset_of!(Cpu, reports);

/// Gives this CPU its number and its data. Before that nothing may ask which CPU it is.
pub fn start(number: usize) {
    const GS_BASE: u32 = 0xc000_0101;
    const EFER: u32 = 0xc000_0080;
    const PAT: u32 = 0x277;

    let own = &CPUS[number];
    let address = &raw const *own as u64;
    own.own.store(address, Relaxed);
    own.number.store(number as u32, Relaxed);
    // SAFETY: the registers exist on every x86_64 CPU, and nothing uses the base of `gs` before this.
    // Nobody reads the state yet.
    unsafe {
        write(GS_BASE, address);
        *own.state.get() = State {
            cr0: cr0(),
            cr3: cr3(),
            cr4: cr4(),
            efer: read(EFER),
            pat: read(PAT),
        };
    }
}

/// A task with interrupts on can be on another CPU before it has used the answer.
pub fn this() -> &'static Cpu {
    let own: *const Cpu;
    // SAFETY: `start` has put the address of a static there, and it stays the same.
    unsafe {
        asm!("mov {}, gs:[0]", out(reg) own, options(nostack, preserves_flags, readonly));
        &*own
    }
}

macro_rules! read_control {
    ($name:ident, $register:literal) => {
        pub fn $name() -> u64 {
            let value: u64;
            // SAFETY: reading it changes nothing.
            unsafe { asm!(concat!("mov {}, ", $register), out(reg) value, options(nomem, nostack, preserves_flags)) };
            value
        }
    };
}

read_control!(cr0, "cr0");
read_control!(cr3, "cr3");
read_control!(cr4, "cr4");

pub fn interrupts_off() {
    // SAFETY: with interrupts off nothing happens that could not happen with them on.
    unsafe { asm!("cli", options(nostack, preserves_flags)) };
}

pub fn interrupts_on() {
    // SAFETY: called only when all handlers are in place.
    unsafe { asm!("sti", options(nostack, preserves_flags)) };
}

pub fn are_interrupts_on() -> bool {
    let flags: u64;
    // SAFETY: only reads the flags, by way of the stack.
    unsafe { asm!("pushfq", "pop {}", out(reg) flags, options(preserves_flags)) };
    flags & 1 << 9 != 0
}

/// Turns interrupts off for as long as the result lives, then on again if they were on. This belongs to
/// the code that has it, not to a CPU: a task can drop it on another one.
#[must_use = "interrupts go on again when this is dropped"]
pub struct InterruptsOff {
    were_on: bool,
}

impl InterruptsOff {
    #[inline(always)]
    pub fn new() -> Self {
        let were_on = are_interrupts_on();
        interrupts_off();
        InterruptsOff { were_on }
    }
}

impl Drop for InterruptsOff {
    #[inline(always)]
    fn drop(&mut self) {
        if self.were_on {
            interrupts_on();
        }
    }
}

/// Turns interrupts on together with the halt, and off again behind it: one that comes before the halt
/// ends it and is not missed. They are off before.
#[unsafe(naked)]
pub extern "C" fn halt_until_interrupt() {
    // After `sti` the next instruction still runs without them.
    naked_asm!("sti", "hlt", "cli", "ret");
}

/// The same in two steps, to see it go wrong: after the first one an interrupt can come whose work the halt
/// then leaves lying.
#[unsafe(naked)]
pub extern "C" fn halt_after_interrupts_on() {
    naked_asm!("sti", "nop", "hlt", "cli", "ret");
}

/// Whether an interrupt that came at this address has ended one of these halts. Between the `hlt` and the
/// `cli` is the only place for it, also for a second one that comes right after the first.
pub fn has_ended_halt(rip: u64) -> bool {
    let behind = |halt: extern "C" fn(), length: u64| halt as usize as u64 + length;
    rip == behind(halt_until_interrupt, 2) || rip == behind(halt_after_interrupts_on, 3)
}

/// Halts until `ready`. Interrupts are off when it looks, and when it returns.
pub fn sleep_until(ready: impl Fn() -> bool) {
    interrupts_off();
    while !ready() {
        halt_until_interrupt();
    }
}

/// For good. Only an NMI still gets through.
pub fn stop() -> ! {
    loop {
        // SAFETY: stops the CPU with interrupts off; no memory is touched.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

/// The time, in steps of the time stamp counter.
pub fn now() -> u64 {
    // SAFETY: every x86_64 CPU has the counter, and CR4.TSD does not bind the kernel.
    unsafe { _rdtsc() }
}

/// The time between what comes before this in the program and what comes behind it. The instruction alone
/// is not ordered with the reads around it: it can take the time before an earlier read has its value,
/// and a later one can begin first.
pub fn now_in_order() -> u64 {
    // SAFETY: every x86_64 CPU has the instruction, and it only waits.
    let fence = || unsafe { asm!("lfence", options(nostack, preserves_flags)) };
    fence();
    let now = now();
    fence();
    now
}

/// The same, and the number of the CPU whose clock that is.
pub fn now_and_here() -> (u64, usize) {
    let _off = InterruptsOff::new();
    (now_in_order(), this().number())
}

/// Whether QEMU runs without KVM, so that the CPU is a program.
pub fn is_emulated() -> bool {
    /// This is a virtual machine, and the leaf below names it.
    const HYPERVISOR: u32 = 1 << 31;
    let name = __cpuid(0x4000_0000);
    let name = [name.ebx, name.ecx, name.edx].map(u32::to_le_bytes);
    __cpuid(1).ecx & HYPERVISOR != 0 && name.as_flattened() == b"TCGTCGTCGTCG"
}

/// # Safety
/// The model specific register exists.
pub unsafe fn read(register: u32) -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: the caller answers for it. Reading those that are used here changes nothing.
    unsafe {
        asm!("rdmsr", in("ecx") register, out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags));
    }
    u64::from(high) << 32 | u64::from(low)
}

/// # Safety
/// The model specific register exists, takes the value, and what the CPU does then breaks nothing.
pub unsafe fn write(register: u32, value: u64) {
    // SAFETY: the caller answers for it.
    unsafe {
        asm!("wrmsr", in("ecx") register, in("eax") value as u32, in("edx") (value >> 32) as u32, options(nostack, preserves_flags));
    }
}
