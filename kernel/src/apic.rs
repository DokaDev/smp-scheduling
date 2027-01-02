// SPDX-License-Identifier: GPL-2.0-or-later
//! The local interrupt controller of each CPU in x2APIC mode, where its registers are model specific
//! registers: its timer, and messages to other CPUs. The old controller is taken out of the way.
//!
//! The timer runs once for each time it is set. Times are steps of the time stamp counter.

use core::arch::asm;
use core::arch::x86_64::__cpuid;
use core::sync::atomic::{
    AtomicBool, AtomicPtr, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use crate::cpu::{self, CPUS, InterruptsOff, MOST, read, write};
use crate::exceptions::{interrupt_entry, set_handler};
use crate::machine::{self, out8};
use crate::report::{self, Limit};
use crate::{run, tasks, wake};

/// Vectors. The old controller gets 0x20 to 0x2f.
pub const TIMER: u64 = 0x40;
const CALL: u64 = 0x41;
const MESSAGE: u64 = 0x42;
/// Free for a handler of the measurements.
pub const MEASURED: u64 = 0x43;
const SPURIOUS: u64 = 0xff;
const OLD: u8 = 0x20;

const APIC_BASE: u32 = 0x1b;
const ENABLED: u64 = 1 << 11;
const X2APIC: u64 = 1 << 10;

const ID: u32 = 0x802;
const END_OF_INTERRUPT: u32 = 0x80b;
const SPURIOUS_VECTOR: u32 = 0x80f;
const SOFTWARE_ENABLE: u64 = 1 << 8;
/// The first of 8 each, with 32 vectors in a word.
const IN_SERVICE: u32 = 0x810;
const REQUESTED: u32 = 0x820;
const COMMAND: u32 = 0x830;
const TIMER_VECTOR: u32 = 0x832;
const MASKED: u64 = 1 << 16;
const INITIAL_COUNT: u32 = 0x838;
const CURRENT_COUNT: u32 = 0x839;
const DIVIDE: u32 = 0x83e;
const DIVIDE_BY_1: u64 = 0b1011;

/// Of a command. All that are sent have bit 14, which says that this is not the end of a level.
const ASSERT: u64 = 1 << 14;
const NMI: u64 = 0b100 << 8;
const INIT: u64 = 0b101 << 8;
const START: u64 = 0b110 << 8;
/// All but the one that sends it.
const ALL_OTHERS: u64 = 0b11 << 18;

/// Steps of the time stamp counter, and of the timer, in `MEASURED_MS`.
static STEPS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
const MEASURED_MS: u64 = 50;

/// How many messages all CPUs together may send. Each one goes through the computer underneath, if there is
/// one. A CPU looks each time it has sent so many itself.
static MOST_SENT: AtomicU64 = AtomicU64::new(200_000 - LOOKS_AFTER * MOST as u64);
const LOOKS_AFTER: u64 = 64;

/// A handler that sets its own timer to a time that has passed gets the next interrupt at once, and does
/// nothing else any more. So both have a limit, and the machine ends with a report: how often in a row that
/// may be, and how often the timer of a CPU may come in 100 ms. In a row 12 were seen with tasks that sleep
/// until times close together, where each can add one, and 20 with 8 CPUs on 3 real ones. The shortest time
/// that a try sets again and again is 20 us.
const MOST_SET_TOO_LATE: u64 = 30;
const COUNTED_MS: u64 = 100;
const MOST_TIMERS: u64 = COUNTED_MS * 1000 / 20;

/// How often an interrupt came that nobody asked for: from the old controller or the spurious one.
static NOBODY_ASKED: AtomicU64 = AtomicU64::new(0);

interrupt_entry!(timer_entry, timer);
interrupt_entry!(call_entry, call);
interrupt_entry!(message_entry, message);

/// Of the first CPU, before the others start. Interrupts stay off.
pub fn start() {
    if __cpuid(1).ecx & 1 << 21 == 0 {
        report::limit(Limit::NoX2apic, format_args!("the CPU has no x2APIC mode"));
    }
    if cpu::is_emulated() {
        MOST_SENT.store(u64::MAX, Relaxed);
    }
    for vector in [SPURIOUS, u64::from(OLD) + 7, u64::from(OLD) + 15] {
        set_handler(vector, nobody_asked);
    }
    set_handler(TIMER, timer_entry);
    set_handler(CALL, call_entry);
    set_handler(MESSAGE, message_entry);
    // SAFETY: nothing else uses the old controller, interrupts are off, and the two vectors at which it
    // can still raise its line 7 with all lines masked have gates.
    unsafe { move_old_controller() };
    start_own();
    measure(MOST_WITHIN);
}

/// Of the CPU that runs this.
pub fn start_own() {
    // SAFETY: the CPU has the mode, interrupts are off, and the vectors have gates. From "registers in
    // memory" to x2APIC mode this takes one write, from "off" it takes two. The count is 0, so the
    // timer does not come before it is set.
    unsafe {
        let base = read(APIC_BASE) | ENABLED;
        write(APIC_BASE, base);
        write(APIC_BASE, base | X2APIC);
        write(SPURIOUS_VECTOR, SOFTWARE_ENABLE | SPURIOUS);
        write(INITIAL_COUNT, 0);
        write(DIVIDE, DIVIDE_BY_1);
        write(TIMER_VECTOR, TIMER);
        cpu::this().id.store(read(ID) as u32, Relaxed);
    }
}

/// Both rates against the interval timer, which has a known one. `most_within`: see `measured_within`.
pub fn measure(most_within: u64) {
    let (steps, within, number) = measured_within(most_within);
    for (to, steps) in STEPS.iter().zip(steps) {
        to.store(steps, Relaxed);
    }
    let [clock, timer] = steps.map(|steps| steps / MEASURED_MS);
    println!(
        "RATES time_stamp_kHz={clock} timer_kHz={timer} within_millionths={within} measurements={number}"
    );
}

/// Whether 50 ms are still 50 ms by the rates that all times of this boot were taken with. For the end of a
/// boot, with interrupts off and no timer set.
pub fn are_rates_right() -> bool {
    /// In millionths.
    const MOST_OFF: u64 = 5000;

    let (steps, within, number) = measured_within(MOST_WITHIN);
    let off = [0, 1].map(|counter| apart(steps[counter], STEPS[counter].load(Relaxed)));
    let off = off[0].max(off[1]);
    let is_right = off <= MOST_OFF;
    println!(
        "RATES_AT_THE_END off_in_millionths={off} within_millionths={within} measurements={number} {}",
        if is_right { "ok" } else { "NOT_EXPECTED" }
    );
    is_right
}

/// With KVM the bounds of 60 measurements were 603 to 3308 millionths apart, 54 of them not more than this.
/// Without KVM and on few CPUs 60 of 200 were.
const MOST_WITHIN: u64 = 1000;

/// The steps of both counters in 50 ms, how close they are known in millionths, and how many measurements that
/// took. If the machine underneath takes the CPU away at the end of the 50 ms, both counters have gone on for
/// too long by the same factor. Then they fit each other, and every time of the boot is wrong: 16.5 % was
/// seen. Two in a row that agree are not enough, on few CPUs both were 3.8 % too high once. So each has bounds,
/// and the first one whose bounds are close counts.
fn measured_within(most: u64) -> ([u64; 2], u64, u64) {
    const MOST: u64 = 60;

    for number in 1..=MOST {
        let (steps, within) = measure_once();
        if within <= most {
            return (steps, within, number);
        }
    }
    report::limit(
        Limit::Rates,
        format_args!("none of {MOST} measurements of the clocks is known within {most} millionths"),
    )
}

/// In millionths of the smaller one.
const fn apart(one: u64, other: u64) -> u64 {
    let less = if one < other { one } else { other };
    scale(one.abs_diff(other), 1_000_000, less)
}

/// The steps of the time stamp counter and of the timer in 50 ms, and how close they are known: the clock by its
/// bounds, and the timer beside it by the time that the readings took. The larger one of the two is a bound for
/// the clock. For the timer both errors add up: half of the bounds, and the longer reading.
fn measure_once() -> ([u64; 2], u64) {
    let ([least, most], [clock_beside, timer], readings) = while_counting(machine::over_50_ms);
    let clock = least.midpoint(most);
    let within = scale((most - least).max(readings), 1_000_000, clock);
    ([clock, scale(timer, clock, clock_beside)], within)
}

/// How far the two counters of this CPU are from the ratio of those that were measured, in millionths. Only the
/// first CPU is measured, and a timer that runs at another rate on one of the others would only be late there.
pub fn ratio_off() -> u64 {
    let [clock, timer] = STEPS.each_ref().map(|steps| steps.load(Relaxed));
    let ((), [own_clock, own_timer], _) = while_counting(|| {
        let begin = cpu::now();
        while cpu::now().saturating_sub(begin) < from_us(1000) {
            core::hint::spin_loop();
        }
    });
    // If the machine underneath takes the CPU away both go on.
    apart(own_timer, scale(timer, own_clock, clock))
}

/// The steps of both counters of this CPU while `wait` runs, and how long the two readings took that count.
/// Interrupts are off, and no timer is set.
fn while_counting<T>(wait: impl FnOnce() -> T) -> (T, [u64; 2], u64) {
    // SAFETY: interrupts are off, and the timer is masked while it counts.
    unsafe {
        write(TIMER_VECTOR, MASKED | TIMER);
        write(INITIAL_COUNT, u64::from(u32::MAX));
    }
    // The machine underneath can stop the CPU between the two readings. So it reads them some times, and
    // the pair with the shortest time around it counts.
    let both = || {
        let read_both = |_| {
            let before = cpu::now();
            // SAFETY: reading the count changes nothing.
            let count = u64::from(u32::MAX) - unsafe { read(CURRENT_COUNT) };
            (cpu::now() - before, before, count)
        };
        (0..8).map(read_both).min().expect("it has read them")
    };
    let (start_took, start, start_count) = both();
    let result = wait();
    let (end_took, end, end_count) = both();
    // SAFETY: as above. 0 stops it.
    unsafe {
        write(INITIAL_COUNT, 0);
        write(TIMER_VECTOR, TIMER);
    }
    let counted = [end - start, end_count - start_count];
    (result, counted, start_took + end_took)
}

pub fn from_us(microseconds: u64) -> u64 {
    scale(microseconds, STEPS[0].load(Relaxed), MEASURED_MS * 1000)
}

pub fn to_ns(steps: u64) -> u64 {
    scale(steps, MEASURED_MS * 1_000_000, STEPS[0].load(Relaxed))
}

pub fn to_us(steps: u64) -> u64 {
    scale(steps, MEASURED_MS * 1000, STEPS[0].load(Relaxed))
}

const fn scale(value: u64, by: u64, of: u64) -> u64 {
    (value as u128 * by as u128 / of as u128) as u64
}

/// The interrupt comes at this time, or at once if it has passed. Replaces what was set before. If
/// the count is too short for the time, the interrupt comes earlier, and `timer` sets it again.
pub fn set_timer(time: u64) {
    let own = cpu::this();
    own.timer_set.store(time, Release);
    let now = cpu::now();
    let steps = time.saturating_sub(now);
    own.timer_steps.store(steps, Relaxed);
    add(&own.timers_set, 1);
    let in_a_row = match steps {
        0 => own.set_too_late.load(Relaxed) + 1,
        _ => 0,
    };
    own.set_too_late.store(in_a_row, Relaxed);
    own.most_too_late.fetch_max(in_a_row, Relaxed);
    if in_a_row > MOST_SET_TOO_LATE {
        report::limit(
            Limit::SetTooLate,
            format_args!(
                "the timer was set to a time that has passed {in_a_row} times in a row, now one of {} us \
                 ago for {}. Its handler began {} us ago",
                to_us(now - time),
                tasks::who_asked_for(time),
                to_us(now.saturating_sub(own.timer_came.load(Relaxed)))
            ),
        );
    }
    let [clock, timer] = STEPS.each_ref().map(|steps| steps.load(Relaxed));
    // A count of 0 would stop the timer.
    let count = (scale(steps, timer, clock) + 1).min(u64::from(u32::MAX));
    // SAFETY: the vector has a gate.
    unsafe { write(INITIAL_COUNT, count) };
}

/// The timer comes as soon as this CPU takes interrupts again, which are off now.
pub fn set_timer_and_wait() {
    set_timer(cpu::now());
    // SAFETY: reading it changes nothing.
    while unsafe { read(REQUESTED + TIMER as u32 / 32) } >> (TIMER % 32) & 1 == 0 {
        core::hint::spin_loop();
    }
}

pub fn stop_timer() {
    cpu::this().timer_set.store(0, Relaxed);
    // SAFETY: an interrupt that is on its way still has its gate.
    unsafe { write(INITIAL_COUNT, 0) };
}

/// What every handler of the timer does first. `rip` is where it came. Returns the time, and the end of
/// the time that the run may take, if this CPU takes part in one.
pub fn timer_came(rip: u64) -> Option<(u64, u64)> {
    let own = cpu::this();
    let now = cpu::now();
    end_of_interrupt();
    own.timer_came.store(now, Relaxed);
    // In this order: see `tasks::halts_uncalled`.
    tasks::interrupt_came(rip);
    let was_set = own.timer_set.load(Relaxed);
    own.timer_set.store(0, Release);
    if was_set > 0 && own.set_too_late.load(Relaxed) == 0 {
        let late = now.saturating_sub(was_set);
        own.timer_late.fetch_max(late, Relaxed);
        add(&own.timers_late, late);
        add(&own.timers_in_time, 1);
        // By more than a hundredth of the time it was set to.
        let is_early = was_set.saturating_sub(now) * 100 > own.timer_steps.load(Relaxed);
        own.timers_early.fetch_add(u64::from(is_early), Relaxed);
    }
    let timers = own.timers.load(Relaxed) + 1;
    own.timers.store(timers, Relaxed);
    if now.saturating_sub(own.counted_since.load(Relaxed)) > from_us(COUNTED_MS * 1000) {
        own.counted_since.store(now, Relaxed);
        own.timers_before.store(timers, Relaxed);
    }
    let lately = timers - own.timers_before.load(Relaxed);
    if lately > MOST_TIMERS {
        report::limit(
            Limit::TooOften,
            format_args!("the timer came {lately} times in {COUNTED_MS} ms"),
        );
    }
    let deadline = own.deadline.load(Relaxed);
    if deadline == 0 {
        return None;
    }
    if now >= deadline {
        report::too_long(rip);
    }
    Some((now, deadline))
}

extern "C" fn timer_without_tasks(rip: u64) {
    if let Some((_, deadline)) = timer_came(rip) {
        set_timer(deadline);
    }
}

/// What the timer calls, an `extern "C" fn(u64)`. The gate stays the same: the timer of another CPU can come
/// at any time, and a CPU may read a gate in parts. Without KVM one took half of the old address and half
/// of the new one.
static HANDLES_TIMER: AtomicPtr<()> = AtomicPtr::new(timer_without_tasks as *mut ());

extern "C" fn timer(rip: u64) {
    let handler = HANDLES_TIMER.load(Acquire);
    // SAFETY: only functions of this type are written there.
    let handler: extern "C" fn(u64) = unsafe { core::mem::transmute(handler) };
    handler(rip);
}

pub fn handle_timer(handler: extern "C" fn(u64)) {
    HANDLES_TIMER.store(handler as *mut (), Release);
}

pub fn handle_timer_without_tasks() {
    handle_timer(timer_without_tasks);
}

/// Only ends the halt. The CPU then looks for what it is called for.
extern "C" fn call(rip: u64) {
    end_of_interrupt();
    let own = cpu::this();
    // In this order: see `tasks::halts_uncalled`.
    tasks::interrupt_came(rip);
    own.calls_seen.store(own.calls.load(Acquire), Release);
    let received = &own.received;
    received.store(received.load(Relaxed) + 1, Relaxed);
}

/// The messages of the second vector that came to a CPU. `Cpu::received` has the calls in it too.
#[repr(align(128))]
struct Messages {
    came: AtomicU64,
    /// When the last one did, by the clock of this CPU.
    at: AtomicU64,
}
static MESSAGES: [Messages; MOST] = [const {
    Messages {
        came: AtomicU64::new(0),
        at: AtomicU64::new(0),
    }
}; MOST];

/// Of the second vector. It says when it came, and nothing else is asked with it. So the clock comes first, and the
/// end of the interrupt last, which leaves the virtual machine.
extern "C" fn message(rip: u64) {
    let now = cpu::now();
    let own = cpu::this();
    let messages = &MESSAGES[own.number()];
    messages.at.store(now, Relaxed);
    tasks::interrupt_came(rip);
    add(&own.received, 1);
    // Who sees the number also sees when it came, and that the halt has ended.
    messages
        .came
        .store(messages.came.load(Relaxed) + 1, Release);
    end_of_interrupt();
}

/// Some messages of the second vector to each other CPU: each of them has to come once. Called by the first CPU,
/// with interrupts off.
pub fn do_messages_come() -> bool {
    const ROUNDS: u64 = 10;
    const LIMIT_US: u64 = 1_000_000;

    let received = AtomicU64::new(0);
    for other in &CPUS[1..wake::there()] {
        let number = other.number();
        let is_over = AtomicBool::new(false);
        run::on(&[0, number], "messages", LIMIT_US, &|place| {
            if place == 1 {
                // Interrupts are on.
                while !is_over.load(Acquire) {
                    core::hint::spin_loop();
                }
                return;
            }
            let before = messages_came(number);
            for round in 1..=ROUNDS {
                send_message(number);
                while messages_came(number) < before + round {
                    core::hint::spin_loop();
                }
            }
            received.fetch_add(messages_came(number) - before, Relaxed);
            is_over.store(true, Release);
        });
    }
    let sent = ROUNDS * (wake::there() as u64 - 1);
    let received = received.into_inner();
    let good = received == sent;
    println!(
        "MESSAGES_OF_THE_SECOND_VECTOR sent={sent} received={received} {}",
        if good { "ok" } else { "NOT_EXPECTED" }
    );
    good
}

/// How many of the second vector.
pub fn messages_came(cpu: usize) -> u64 {
    MESSAGES[cpu].came.load(Acquire)
}

/// When the last one of these did, by its clock.
pub fn message_came_at(cpu: usize) -> u64 {
    MESSAGES[cpu].at.load(Acquire)
}

/// Of a counter that only this CPU writes.
fn add(counter: &AtomicU64, more: u64) {
    counter.store(counter.load(Relaxed) + more, Relaxed);
}

/// For a report: what only this CPU can read. Which of the interrupts of the timer and of messages wait to
/// be taken, which are in service (bit 0 and bit 1), and what is left of the count of the timer. 0 is a timer
/// that does not run.
pub fn note_state() {
    // SAFETY: every x86_64 CPU has the register.
    if unsafe { read(APIC_BASE) } & X2APIC == 0 {
        // The registers below are not there yet, and reading one is an exception.
        return;
    }
    let both = |first: u32| {
        let of = |vector: u64| {
            // SAFETY: reading it changes nothing.
            let word = unsafe { read(first + vector as u32 / 32) };
            word >> (vector % 32) & 1
        };
        of(TIMER) | of(CALL) << 1
    };
    // SAFETY: as above.
    let left = unsafe { read(CURRENT_COUNT) };
    let [waits, in_service, count] = &cpu::this().controller;
    waits.store(both(REQUESTED), Relaxed);
    in_service.store(both(IN_SERVICE), Relaxed);
    count.store(left, Relaxed);
}

/// Without it no other interrupt of the same or a lower class comes.
pub fn end_of_interrupt() {
    // SAFETY: called once in each interrupt that the controller marks as being in service.
    unsafe { write(END_OF_INTERRUPT, 0) };
}

/// A write to such a register does not wait for the writes to memory before it, and who gets the
/// message looks at that memory.
/// Without the fences all tries pass: that what was written before is seen first is not guaranteed for this
/// register, but here each such write leaves the virtual machine. So this is a matter of reading.
fn send(command: u64) {
    // SAFETY: only waits. The callers send INIT, a start, an NMI or a vector that has a gate.
    unsafe {
        asm!("mfence", "lfence", options(nostack, preserves_flags));
        write(COMMAND, ASSERT | command);
    }
}

pub fn init_all_others() {
    send(ALL_OTHERS | INIT);
}

/// They begin in this page, which is below 1 MiB. One that has begun does not listen to a second one.
pub fn start_all_others(page: u64) {
    send(ALL_OTHERS | START | page);
}

/// Not to all others at once: a CPU that is too many has no table of exceptions, and an NMI would start the
/// machine again.
pub fn stop_one(id: u32) {
    send(u64::from(id) << 32 | NMI);
}

/// The CPU with this number stops to halt. Interrupts are off.
pub fn call_one(cpu: usize) {
    CPUS[cpu].calls.fetch_add(1, Release);
    send_one(cpu, CALL);
}

/// See `message`. For measuring how long it takes.
pub fn send_message(cpu: usize) {
    let _off = InterruptsOff::new();
    send_one(cpu, MESSAGE);
}

/// By a handler that is not in here.
pub fn count_received() {
    add(&cpu::this().received, 1);
}

/// All vectors count for the same limit. Interrupts are off.
pub fn send_one(cpu: usize, vector: u64) {
    let sent = &cpu::this().sent;
    let count = sent.load(Relaxed) + 1;
    sent.store(count, Relaxed);
    if count.is_multiple_of(LOOKS_AFTER) {
        let all = sent_count();
        assert!(all <= MOST_SENT.load(Relaxed), "{all} messages were sent");
    }
    send(u64::from(CPUS[cpu].id.load(Relaxed)) << 32 | vector);
}

/// Of all CPUs. Exact when they do nothing any more.
pub fn sent_count() -> u64 {
    CPUS.iter().map(|cpu| cpu.sent.load(Relaxed)).sum()
}

/// Of the CPU whose timer came most often.
pub fn most_timers() -> u64 {
    let all = CPUS.iter().map(|cpu| cpu.timers.load(Relaxed));
    all.max().unwrap_or(0)
}

/// When the last timer of this CPU came, by its own clock.
pub fn timer_came_at(cpu: usize) -> u64 {
    CPUS[cpu].timer_came.load(Relaxed)
}

pub fn timers_of(cpu: usize) -> u64 {
    CPUS[cpu].timers.load(Relaxed)
}

/// Of the timers of all CPUs, since the start.
pub struct Timers {
    pub set: u64,
    pub came: u64,
    /// How often one came before its time. Some of that is right: one that has come while interrupts are off is
    /// taken later, and by then the timer may be set to another time.
    pub early: u64,
    /// How late all those together came whose time had not passed when they were set, in steps of the time stamp
    /// counter, and how many they were.
    pub late: u64,
    pub in_time: u64,
}

pub fn timers() -> Timers {
    let all = |of: fn(&cpu::Cpu) -> &AtomicU64| CPUS.iter().map(|cpu| of(cpu).load(Relaxed)).sum();
    Timers {
        set: all(|cpu| &cpu.timers_set),
        came: all(|cpu| &cpu.timers),
        early: all(|cpu| &cpu.timers_early),
        late: all(|cpu| &cpu.timers_late),
        in_time: all(|cpu| &cpu.timers_in_time),
    }
}

/// The longest row of times that had passed when a CPU set its timer to them.
pub fn most_too_late() -> u64 {
    let all = CPUS.iter().map(|cpu| cpu.most_too_late.load(Relaxed));
    all.max().unwrap_or(0)
}

/// The latest that a timer came, of all CPUs, since this was asked last. If a CPU halts for too long beside
/// work it tells a timer that came late from one that nobody has set.
pub fn latest_timer() -> u64 {
    let all = CPUS.iter().map(|cpu| cpu.timer_late.swap(0, Relaxed));
    all.max().unwrap_or(0)
}

pub fn nobody_asked_count() -> u64 {
    NOBODY_ASKED.load(Relaxed)
}

/// Neither of the two controllers has marked such an interrupt as being in service, so there is
/// nothing to end.
#[unsafe(naked)]
extern "C" fn nobody_asked() {
    core::arch::naked_asm!("lock inc qword ptr [rip + {}]", "iretq", sym NOBODY_ASKED)
}

/// Moves its vectors away from those of the exceptions and masks all its lines.
///
/// # Safety
/// Nothing uses it.
unsafe fn move_old_controller() {
    for (port, value) in [
        (0x20, 0x11), // the next three writes to each set it up
        (0xa0, 0x11),
        (0x21, OLD), // vectors
        (0xa1, OLD + 8),
        (0x21, 0x04), // the second one is at line 2 of the first
        (0xa1, 0x02),
        (0x21, 0x01), // mode
        (0xa1, 0x01),
        (0x21, 0xff), // masks
        (0xa1, 0xff),
    ] {
        // SAFETY: the caller answers for it.
        unsafe { out8(port, value) };
    }
}
