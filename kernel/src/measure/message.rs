// SPDX-License-Identifier: GPL-2.0-or-later
//! A message to another CPU: what the sender pays, and when it is there. There and back, each way with a look at the
//! clock of each side: in half of the sum the difference of the two clocks falls out.

use core::sync::atomic::{
    AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use super::{Block, Conditions, LIMIT_US, Measured, work};
use crate::{apic, cpu, run};

const ROUNDS: u32 = 5;
/// There and back, in each round.
const TRIES: u64 = 200;
/// With a halt of 5 ms in front of each.
const FEW_TRIES: u64 = 40;
/// Of the same kind, before those that count: how long KVM waits in a loop after a halt depends on the halts before.
const BEFORE: u64 = 10;

/// What the CPU does that gets the message.
#[derive(Clone, Copy, PartialEq)]
enum Other {
    Computes,
    /// For so long before.
    Halted(u64),
    /// Computes with interrupts off until the message was sent, and takes them then.
    Off,
}

const fn of(name: &'static str, tries: u64, run: fn(&mut Measured, &Conditions)) -> Block {
    Block {
        name,
        rounds: ROUNDS,
        cpus: 2,
        busy: 0,
        series: &["arrives_ns", "sender_ns", "answer_ns"],
        earlier: None,
        messages: 2 * (BEFORE + tries),
        run,
    }
}

const COMPUTES: &str = "MESSAGE other=computes";
const CPUID: &str = "EXIT what=cpuid";

pub const BLOCKS: [Block; 6] = [
    Block {
        name: "EXIT what=message",
        rounds: ROUNDS,
        cpus: 2,
        busy: 0,
        series: &["ns"],
        earlier: None,
        messages: 2 * (BEFORE + TRIES),
        run: |measured, _| {
            let messages = [const { Message::new() }; MOST];
            send_all(measured, Other::Computes, &messages);
            for message in &messages[2 * BEFORE as usize..] {
                measured.series(0).add(message.paid.load(Relaxed) as i64);
            }
        },
    },
    of(COMPUTES, TRIES, |measured, _| {
        measure(measured, Other::Computes, TRIES)
    }),
    of("MESSAGE other=computes_again", TRIES, |measured, _| {
        measure(measured, Other::Computes, TRIES)
    }),
    of("MESSAGE other=halted_50", TRIES, |measured, _| {
        measure(measured, Other::Halted(50), TRIES)
    }),
    of("MESSAGE other=halted_5000", FEW_TRIES, |measured, _| {
        measure(measured, Other::Halted(5_000), FEW_TRIES)
    }),
    of("MESSAGE other=off", TRIES, |measured, _| {
        measure(measured, Other::Off, TRIES)
    }),
];

/// What one of the two writes for the other one. In a line of its own.
#[repr(align(128))]
struct Side {
    /// Number of the message for which it is in its state, and of the one that it has sent.
    ready: AtomicU64,
    sent: AtomicU64,
}

/// Of one message, in steps of the clock.
struct Message {
    /// When the sender began, how long it was busy with it, and how long until it saw that the other one had it.
    began: AtomicU64,
    paid: AtomicU64,
    answer: AtomicU64,
    /// When it came, by the other clock. With `Off`: how long that was after interrupts were on again.
    came: AtomicU64,
    /// How often the other CPU has halted for it, and from right before that until it came, by its clock.
    halts: AtomicU64,
    halted: AtomicU64,
}

/// There and back, in the order in which they are sent.
const MOST: usize = 2 * (BEFORE + TRIES) as usize;

fn measure(measured: &mut Measured, other: Other, tries: u64) {
    let messages = [const { Message::new() }; MOST];
    let messages = &messages[..2 * (BEFORE + tries) as usize];
    send_all(measured, other, messages);
    let of = |word: &AtomicU64| word.load(Relaxed) as i64;
    let messages = &messages[2 * BEFORE as usize..];
    for there_and_back in messages.as_chunks::<2>().0 {
        let arrives = there_and_back.iter().map(|one| match other {
            Other::Off => of(&one.came),
            _ => of(&one.came) - of(&one.began),
        });
        measured.series(0).add(arrives.sum::<i64>() / 2);
        let answers = there_and_back.iter().map(|one| of(&one.answer));
        measured.series(2).add(answers.sum::<i64>() / 2);
        for one in there_and_back {
            measured.series(1).add(of(&one.paid));
        }
    }
    measured.halts = messages.iter().map(|one| one.halts.load(Relaxed)).sum();
    let halts = matches!(other, Other::Halted(_));
    // Its own timer would end a halt too early.
    measured.check(
        messages
            .iter()
            .all(|one| one.halts.load(Relaxed) == u64::from(halts)),
        "not one halt for each message",
    );
    if let Other::Halted(_) = other {
        // A CPU that was taken away right before it has halted for a shorter time.
        measured.halts_of(messages.iter().map(|one| of(&one.halted)));
    }
}

impl Message {
    const fn new() -> Self {
        Self {
            began: AtomicU64::new(0),
            paid: AtomicU64::new(0),
            answer: AtomicU64::new(0),
            came: AtomicU64::new(0),
            halts: AtomicU64::new(0),
            halted: AtomicU64::new(0),
        }
    }
}

/// Two CPUs in turns.
fn send_all(measured: &mut Measured, other: Other, messages: &[Message]) {
    /// So that the other one is in its state for sure. Far more than the way of the word between the two.
    const SETTLES_US: u64 = 2;

    let sides = [const {
        Side {
            ready: AtomicU64::new(0),
            sent: AtomicU64::new(0),
        }
    }; 2];
    let took = AtomicU64::new(0);
    let waits_us = match other {
        Other::Halted(us) => us,
        _ => SETTLES_US,
    };
    run::on(&[0, 1], "message", LIMIT_US, &|place| {
        let [own, its] = [&sides[place], &sides[1 - place]];
        let first = cpu::now();
        for (number, message) in (1..).zip(messages) {
            if number % 2 == place as u64 {
                receive(own, its, number, message, other);
                continue;
            }
            while its.ready.load(Acquire) < number {
                core::hint::spin_loop();
            }
            let end = cpu::now() + apic::from_us(waits_us);
            while cpu::now() < end {
                core::hint::spin_loop();
            }
            send(own, 1 - place, number, message);
        }
        // The first CPU gets the last one, so it ends last.
        if place == 0 {
            took.store(cpu::now().saturating_sub(first), Relaxed);
        }
    });
    measured.took = took.into_inner();
    // The one with which the other CPU was called.
    measured.sent_around = 1;
}

fn send(own: &Side, to: usize, number: u64, message: &Message) {
    let before = apic::messages_came(to);
    let began = cpu::now_in_order();
    apic::send_message(to);
    let paid = cpu::now_in_order();
    own.sent.store(number, Release);
    while apic::messages_came(to) == before {
        core::hint::spin_loop();
    }
    let seen = cpu::now_in_order();
    message.began.store(began, Relaxed);
    message.paid.store(paid.saturating_sub(began), Relaxed);
    message.answer.store(seen.saturating_sub(began), Relaxed);
}

fn receive(own: &Side, its: &Side, number: u64, message: &Message, other: Other) {
    /// Of `work`, between two looks. Far less than a message takes.
    const PIECE: u64 = 10;

    let here = cpu::this().number();
    let before = apic::messages_came(here);
    let has_come = || apic::messages_came(here) != before;
    let mut began = 0;
    match other {
        Other::Computes => {
            own.ready.store(number, Release);
            while !has_come() {
                work(PIECE);
            }
        }
        Other::Halted(_) => {
            cpu::interrupts_off();
            own.ready.store(number, Release);
            let halts_at = cpu::now();
            let mut halts = 0;
            while !has_come() {
                halts += 1;
                cpu::halt_until_interrupt();
            }
            cpu::interrupts_on();
            let halted = apic::message_came_at(here).saturating_sub(halts_at);
            message.halted.store(halted, Relaxed);
            message.halts.store(halts, Relaxed);
        }
        Other::Off => {
            cpu::interrupts_off();
            own.ready.store(number, Release);
            while its.sent.load(Acquire) < number {
                work(PIECE);
            }
            began = cpu::now_in_order();
            cpu::interrupts_on();
            while !has_come() {
                core::hint::spin_loop();
            }
        }
    }
    let came = apic::message_came_at(here);
    message.came.store(came.saturating_sub(began), Relaxed);
}

/// Sending leaves the machine if there is one underneath. If it costs far less than another exit, the CPU has done it
/// by itself, or nothing was sent. `of` gives the medians of a whole boot.
pub fn is_below_an_exit(mut of: impl FnMut(&str) -> Option<[i64; 4]>) -> Option<&'static str> {
    let [exit, ..] = of(CPUID)?;
    let [_, sender, ..] = of(COMPUTES)?;
    (!cpu::is_emulated() && 2 * sender < exit)
        .then_some("MESSAGE other=computes: the sender pays less than an exit")
}
