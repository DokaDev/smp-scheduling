// SPDX-License-Identifier: GPL-2.0-or-later
//! What one CPU does alone: two looks at the clock with something known in between, and each thing that leaves the
//! machine if there is one underneath.

use core::arch::x86_64::__cpuid;
use core::sync::atomic::{
    AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use super::{Block, Conditions, IN_A_ROUND, Measured, Value, work};
use crate::cpu::{self, InterruptsOff};
use crate::exceptions::{interrupt_entry, set_handler};
use crate::{apic, tasks};

const ROUNDS: u32 = 5;
/// In each round.
const TRIES: usize = 200;
/// Before those that count: what they use is near by then.
const BEFORE: usize = 10;

pub const CONTROLS: [Block; 2] = [
    Block {
        name: "CONTROL what=empty",
        rounds: ROUNDS,
        cpus: 1,
        busy: 0,
        series: &["ns"],
        earlier: None,
        messages: 0,
        run: empty,
    },
    Block {
        name: "CONTROL what=hundred",
        rounds: ROUNDS,
        cpus: 1,
        busy: 0,
        series: &["ns"],
        earlier: None,
        messages: 0,
        run: hundred,
    },
];

pub const EXITS: [Block; 3] = [
    Block {
        name: "EXIT what=cpuid",
        rounds: ROUNDS,
        cpus: 1,
        busy: 0,
        series: &["ns"],
        earlier: None,
        messages: 0,
        run: |measured, _| time_of(measured, || _ = __cpuid(0)),
    },
    Block {
        name: "EXIT what=timer",
        rounds: ROUNDS,
        cpus: 1,
        busy: 0,
        series: &["ns"],
        earlier: None,
        messages: 0,
        run: timer,
    },
    Block {
        name: "EXIT what=end",
        rounds: ROUNDS,
        cpus: 1,
        busy: 0,
        series: &["ns"],
        earlier: None,
        messages: (BEFORE + TRIES) as u64,
        run: end,
    },
];

/// Before the other CPUs take part in anything.
pub fn start() {
    set_handler(apic::MEASURED, ends_entry);
}

/// With interrupts off.
fn time_of(measured: &mut Measured, what: impl Fn()) {
    let _off = InterruptsOff::new();
    let first = cpu::now();
    for number in 0..BEFORE + TRIES {
        let begin = cpu::now_in_order();
        what();
        let steps = cpu::now_in_order() as i64 - begin as i64;
        if number >= BEFORE {
            measured.series(0).add(steps);
        }
    }
    measured.took = cpu::now().saturating_sub(first);
}

/// Nothing in between.
fn empty(measured: &mut Measured, _: &Conditions) {
    const EXPECTED_NS: u64 = 20;
    const MOST_NS: u64 = 30;

    time_of(measured, || ());
    let steps = measured.series(0).median_of_round();
    measured.value(
        "expected",
        Value::Steps((apic::from_us(EXPECTED_NS) / 1000) as i64),
    );
    measured.check_time(
        steps >= 0 && apic::to_ns(steps as u64) <= MOST_NS,
        "two looks at the clock are too far apart",
    );
}

/// 100 multiplications, each of which waits for the one before, take 100 times as long as one. Less would mean that
/// the clock is read before they are done.
fn hundred(measured: &mut Measured, conditions: &Conditions) {
    const MULTIPLICATIONS: u64 = 100;
    /// In hundredths. The clock has steps of 10 ns on some machines.
    const MOST_OFF: u64 = 25;

    time_of(measured, || ());
    let empty = measured.series(0).median_of_round();
    measured.series(0).forget_round();
    time_of(measured, || work(MULTIPLICATIONS / IN_A_ROUND));
    let steps = measured.series(0).median_of_round();
    let expected = empty + (MULTIPLICATIONS / IN_A_ROUND * conditions.work / 1000) as i64;
    measured.value("expected", Value::Steps(expected));
    measured.check_time(
        steps.abs_diff(expected) * 100 <= MOST_OFF * expected.unsigned_abs(),
        "100 multiplications do not take 100 times as long as one",
    );
}

/// Sets the timer, far enough away that it does not come.
fn timer(measured: &mut Measured, _: &Conditions) {
    const FAR_US: u64 = 1_000_000;

    let _off = InterruptsOff::new();
    let far = cpu::now() + apic::from_us(FAR_US);
    time_of(measured, || apic::set_timer(far));
    apic::stop_timer();
}

/// How long the last one took, in steps of the clock, + 1.
static END_TOOK: AtomicU64 = AtomicU64::new(0);

interrupt_entry!(ends_entry, ends);

extern "C" fn ends(rip: u64) {
    tasks::interrupt_came(rip);
    let begin = cpu::now_in_order();
    apic::end_of_interrupt();
    let steps = cpu::now_in_order().saturating_sub(begin);
    apic::count_received();
    END_TOOK.store(steps + 1, Release);
}

/// The end of an interrupt, each time of one that has really come: a message of this CPU to itself.
fn end(measured: &mut Measured, _: &Conditions) {
    // No run is around it that would end it.
    const LOST_AFTER_US: u64 = 1_000_000;

    let number = cpu::this().number();
    let first = cpu::now();
    cpu::interrupts_on();
    for so_far in 0..BEFORE + TRIES {
        END_TOOK.store(0, Relaxed);
        {
            let _off = InterruptsOff::new();
            apic::send_one(number, apic::MEASURED);
        }
        let lost_at = cpu::now() + apic::from_us(LOST_AFTER_US);
        let mut took = 0;
        while took == 0 && cpu::now() < lost_at {
            took = END_TOOK.load(Acquire);
            core::hint::spin_loop();
        }
        if took == 0 {
            measured.check(false, "a message of a CPU to itself has not come");
            break;
        }
        if so_far >= BEFORE {
            measured.series(0).add(took as i64 - 1);
        }
    }
    cpu::interrupts_off();
    measured.took = cpu::now().saturating_sub(first);
}
