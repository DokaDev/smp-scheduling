// SPDX-License-Identifier: GPL-2.0-or-later
//! The end of the machine, by any CPU, and what it says before that.
//!
//! A CPU that has something to report writes it into its own memory first. Then the first one that gets
//! `REPORTER` stops all others with an NMI, and is the only one that uses the serial port from then on:
//! it prints its own report, those of the others that had one at the same time, and for each of the
//! rest where it was stopped and what it was waiting for.
//!
//! If all CPUs hang with interrupts off nobody is left who could report that. Only tools/boot.sh sees it, by
//! its limit.

use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::sync::atomic::{
    AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};

use crate::cpu::{self, CPUS, Text};
use crate::exceptions::is_before_count;
use crate::stacks::Around;
use crate::{apic, machine, run, tasks, wake};

const NOBODY: usize = usize::MAX;
static REPORTER: AtomicUsize = AtomicUsize::new(NOBODY);

/// Vector, first and last address in `cr2`, and number of CPUs, of the exceptions this run is made for.
static EXPECTED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Stands for a vector in `expect`. The address is then the number of CPUs that are back.
pub const TOO_LONG: u64 = 256;
/// The same. The address is then the number of tasks that have not ended.
pub const ALL_WAIT: u64 = 257;

/// The same. The address is then a `Limit`.
pub const LIMIT: u64 = 258;

/// What the kernel looks at all the time, or at the start, and does not go on with if it is not right.
#[derive(Clone, Copy)]
#[repr(u64)]
pub enum Limit {
    /// A CPU has set its timer to a time that had passed, again and again.
    SetTooLate,
    /// The timer of a CPU came too often.
    TooOften,
    /// No measurement of the clocks is known close enough.
    Rates,
    /// The CPU does not have what the interrupt controller needs.
    NoX2apic,
    /// Another CPU does not leave the stack of a task that has its turn here. See `tasks::Watched`.
    StackInUse,
}

/// From now on this exception, with an address in this range, is what the run is made for, and at least
/// so many CPUs have to report it.
pub fn expect(vector: u64, addresses: core::ops::Range<u64>, cpus: usize) {
    EXPECTED[0].store(vector, Relaxed);
    EXPECTED[1].store(addresses.start, Relaxed);
    EXPECTED[2].store(addresses.end - 1, Relaxed);
    EXPECTED[3].store(cpus as u64, Release);
}

pub fn is_expected(vector: u64, cr2: u64) -> bool {
    let cpus = EXPECTED[3].load(Acquire);
    let [of, first, last] = [0, 1, 2].map(|at| EXPECTED[at].load(Relaxed));
    cpus > 0 && vector == of && (first..=last).contains(&cr2)
}

impl Write for Text {
    /// What does not fit is left out.
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let room = &mut self.bytes[self.length..];
        let length = text.len().min(room.len());
        room[..length].copy_from_slice(&text.as_bytes()[..length]);
        self.length += length;
        Ok(())
    }
}

/// Ends the machine with this report.
pub fn end(write: impl FnOnce(&mut Text) -> fmt::Result) -> ! {
    // An interrupt would not come back to this. The NMI looks at the count.
    cpu::interrupts_off();
    cpu::this().reports.fetch_add(1, Relaxed);
    end_counted(write)
}

/// The same, for the exceptions, which have counted before.
pub fn end_counted(write: impl FnOnce(&mut Text) -> fmt::Result) -> ! {
    let own = cpu::this();
    let number = own.number();
    if own.reports.load(Relaxed) > 1 {
        // Something in here has gone wrong. No memory is used for a second report.
        let first = REPORTER
            .compare_exchange(NOBODY, number, AcqRel, Acquire)
            .unwrap_or_else(|first| first);
        if first == NOBODY || first == number {
            println!("\nREPORT_FAILED cpu={number}");
            machine::exit(machine::FAILURE);
        }
        own.stopped.store(true, Release);
        cpu::stop();
    }
    apic::note_state();
    // SAFETY: only this CPU uses it until `stopped` is set, and the count above lets it in here once.
    let text = unsafe { &mut *own.text.get() };
    // `Text` has no errors.
    let _ = write(text);
    own.stopped.store(true, Release);
    if REPORTER
        .compare_exchange(NOBODY, number, AcqRel, Acquire)
        .is_err()
    {
        cpu::stop();
    }
    let others = CPUS[..wake::there()]
        .iter()
        .filter(|cpu| cpu.number() != number);
    if wake::there() > 1 {
        others
            .clone()
            .for_each(|cpu| apic::stop_one(cpu.id.load(Relaxed)));
        let begin = cpu::now();
        // Without KVM a CPU that is not running takes a while.
        let limit = apic::from_us(500_000);
        while cpu::now().saturating_sub(begin) < limit
            && !others.clone().all(|cpu| cpu.stopped.load(Acquire))
        {
            core::hint::spin_loop();
        }
    }
    // The first CPU may have been in the middle of a line.
    println!();
    print_text(text);
    let mut expected = u64::from(own.expected.load(Relaxed));
    let mut reports = 1;
    let [mut not_stopped, mut failed] = [0; 2];
    for other in others {
        let number = other.number();
        if !other.stopped.load(Acquire) {
            println!("NOT_STOPPED cpu={number}");
            not_stopped += 1;
            continue;
        }
        if other.reports.load(Relaxed) > 0 {
            // SAFETY: it has stopped, and what it has written before is seen from here on.
            print_text(unsafe { &*other.text.get() });
            if other.reports.load(Relaxed) > 1 {
                println!("\nREPORT_FAILED cpu={number}");
                failed += 1;
            }
            reports += 1;
            expected += u64::from(other.expected.load(Relaxed));
        } else {
            let (what, at) = other.waits_for();
            println!(
                "STOPPED cpu={number} rip={:#x} in_run={} runs={} stack={} waits_for={what} at={at:#x}",
                other.stopped_at.load(Relaxed),
                other.deadline.load(Relaxed) != 0,
                other.tasks.running(),
                Around(other.stopped_on.load(Relaxed)),
            );
        }
    }
    tasks::print(not_stopped == 0);
    let wanted = EXPECTED[3].load(Acquire);
    println!(
        "REPORTS {reports} expected={expected} wanted={wanted} not_stopped={not_stopped} failed={failed}"
    );
    let good = wanted > 0 && reports >= wanted && reports == expected && not_stopped + failed == 0;
    machine::exit(if good {
        machine::SUCCESS
    } else {
        machine::FAILURE
    })
}

fn print_text(text: &Text) {
    // Cut off at the end of the room, it may end within a character.
    let text = &text.bytes[..text.length];
    let whole = text.utf8_chunks().next().map_or("", |chunk| chunk.valid());
    print!("{whole}");
}

/// Of the first CPU when all is done. A report of another one that has begun by now comes first.
pub fn finish(value: u32) -> ! {
    if REPORTER
        .compare_exchange(NOBODY, 0, AcqRel, Acquire)
        .is_err()
    {
        cpu::stop();
    }
    // One that has begun and comes too late for the port stops, as somebody reports already.
    let begun = CPUS.iter().find(|cpu| cpu.reports.load(Acquire) > 0);
    if let Some(cpu) = begun {
        println!("REPORT_LOST cpu={}", cpu.number());
        machine::exit(machine::FAILURE);
    }
    machine::exit(value)
}

/// Another CPU has something to report. Also for one that nobody has sent.
pub extern "C" fn nmi(rip: u64, rsp: u64) {
    let own = cpu::this();
    // It has a report of its own, stops by itself, and says so.
    if own.reports.load(Relaxed) > 0 || is_before_count(rip) {
        return;
    }
    if REPORTER.load(Acquire) == NOBODY {
        end(|text| {
            writeln!(
                text,
                "NMI cpu={} rip={rip:#x} nobody_has_sent_it",
                own.number()
            )
        });
    }
    apic::note_state();
    own.stopped_at.store(rip, Relaxed);
    own.stopped_on.store(rsp, Relaxed);
    own.stopped.store(true, Release);
    cpu::stop();
}

/// The run this CPU takes part in, or waits for, has gone on for longer than it may.
pub fn too_long(rip: u64) -> ! {
    let own = cpu::this();
    let (what, at) = own.waits_for();
    // The handler runs on the stack of what it has interrupted.
    let stack = Around(&raw const what as u64);
    let (round, looks) = run::looks();
    let expected = is_expected(TOO_LONG, run::back() as u64);
    own.expected.store(expected, Relaxed);
    end(|text| {
        writeln!(
            text,
            "TOO_LONG cpu={} runs={} stack={stack} run={} there={} back={} rip={rip:#x} waits_for={what} \
             at={at:#x} round={round} looks={looks}",
            own.number(),
            own.tasks.running(),
            run::name(),
            run::ready(),
            run::back(),
        )
    })
}

/// All CPUs have halted, tasks are left, and nothing will wake one of them any more.
pub fn all_wait(left: usize) -> ! {
    let own = cpu::this();
    own.expected
        .store(is_expected(ALL_WAIT, left as u64), Relaxed);
    end(|text| {
        writeln!(
            text,
            "ALL_WAIT cpu={} run={} tasks_left={left}",
            own.number(),
            run::name()
        )
    })
}

pub fn limit(which: Limit, what: fmt::Arguments) -> ! {
    let own = cpu::this();
    own.expected
        .store(is_expected(LIMIT, which as u64), Relaxed);
    end(|text| writeln!(text, "LIMIT cpu={} {what}", own.number()))
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    end(|text| writeln!(text, "PANIC cpu={} {info}", cpu::this().number()))
}
