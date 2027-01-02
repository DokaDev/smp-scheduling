// SPDX-License-Identifier: GPL-2.0-or-later
//! The times of docs/plan.md, "Measurements". A block measures one thing. A round has each block once, in an order
//! that is drawn anew, and lies between two reference blocks. If these two differ the round is made again. What came
//! out is printed after the round, as each letter leaves the machine. tools/join.py makes tables of several boots.
//!
//! What is exact counts in every boot, and also in a round that is made again: messages that were sent and came. What is
//! judged by a time counts with KVM only. A CPU that was taken away can be the reason, so the round is made again.

mod alone;
mod limit;
mod lock;
mod message;
mod moves;
mod reference;
mod series;
mod shares;
mod turns;
mod uneven;
mod wakes;

use core::arch::asm;
use core::cell::UnsafeCell;
use core::fmt;
use core::sync::atomic::Ordering::{Acquire, Relaxed};

use crate::cpu::{self, CPUS, MOST};
use crate::{apic, run, wake};
use reference::Reference;
use series::Series;

/// What this boot measures, if it does.
const KIND: Option<&str> = if cfg!(feature = "measure-pairs") {
    Some("measure-pairs")
} else if cfg!(feature = "measure-shares") {
    Some("measure-shares")
} else if cfg!(feature = "measure-locks-a") {
    Some("measure-locks-a")
} else if cfg!(feature = "measure-locks-b") {
    Some("measure-locks-b")
} else if IS_FEWER {
    Some("measure-fewer")
} else {
    None
};
/// For fewer real CPUs than the machine has. One of them is away for ms at once then, so all blocks are longer, and no
/// round can be quiet.
const IS_FEWER: bool = cfg!(feature = "measure-fewer");
/// Of a task, in the rows about turns.
const TURN_US: u64 = 1_000;
/// For one run of a block.
const LIMIT_US: u64 = 5_000_000;
/// All CPUs together may send 200,000 in a boot, and those at its start and end count too.
const MOST_MESSAGES: u64 = 190_000;
/// Mean of a block and the pause behind it.
const MESSAGES_A_SECOND: u64 = 10_000;
/// How often a round is made again, if time and messages are enough for it and for all that come after it, and how far
/// the speeds before and after it may be apart, in hundredths.
const MOST_AGAIN: u32 = 3;
const QUIET: u64 = 5;
/// For all rounds together. tools/measure.py gives a boot 60 s, and the firmware needs some of them.
const MOST_US: u64 = 45_000_000;

const MOST_BLOCKS: usize = 176;
/// Of these with single tries.
const MOST_SERIES: usize = 72;
const MOST_VALUES: usize = 9;
/// Of the blocks that have a second row.
const MOST_EARLIER: usize = 14;

pub struct Block {
    /// As it stands in front of the bar. The same words in each round.
    name: &'static str,
    rounds: u32,
    /// How many it needs. With fewer in the machine it is left out.
    cpus: usize,
    /// How many work in it, if that matters: fewer can be faster than all. Then each round has a reference block with so
    /// many too. 0: that with all.
    busy: usize,
    /// Single tries: what is kept of each. The first one is the one whose p90 and p99 are printed.
    series: &'static [&'static str],
    /// The name of a second row, for what was known at an earlier moment of the same run.
    earlier: Option<&'static str>,
    /// The most that one round of it sends, without the two that each run sends to each other CPU.
    messages: u64,
    run: fn(&mut Measured, &Conditions),
}

impl Block {
    const fn again_with(&self, rounds: u32) -> Self {
        Self { rounds, ..*self }
    }
}

/// What a block may need to know.
pub struct Conditions {
    /// Steps of the clock that `work` takes for 1,000 rounds, in the reference block before the round.
    work: u64,
    /// Rounds in a ms of the first CPU while all others halt. 0 if no block of the round has asked for it.
    speed_of_first: u64,
    /// Half of the time until a woken task runs on the same CPU, in steps of the clock. One number for the whole boot, from
    /// the first round. 0 if it was not measured.
    half_a_switch: u64,
}

impl Conditions {
    fn rounds_in(&self, ns: u64) -> u64 {
        1000 * ns / apic::to_ns(self.work).max(1)
    }

    /// Steps of the clock for so many rounds, with the faster one of all CPUs together and the first one alone.
    fn least_steps_of(&self, rounds: u64) -> u64 {
        let alone = 1000 * apic::from_us(1000) / self.speed_of_first.max(1);
        rounds * self.work.min(alone) / 1000
    }
}

/// What a block has found in one round. All of it is 0 at the beginning, or it would be in the file of the kernel.
pub struct Measured {
    /// In the order of `Block::series`. Only for a block that has some.
    tries: Option<&'static mut [Series; 4]>,
    /// For `Block::earlier`.
    earlier: Option<&'static mut (Measured, Counters)>,
    values: [Option<(&'static str, Value)>; MOST_VALUES],
    /// Steps of the clock from the moment that all have begun to the end of the block, without the run around it.
    took: u64,
    /// By the clock of the CPU on which it has begun.
    began: u64,
    /// Messages with which the run around it begins and ends.
    sent_around: u64,
    turns: u64,
    moves: u64,
    halts: u64,
    wakeups: u64,
    ended_by: &'static str,
    wrong: Option<&'static str>,
    wrong_by_time: Option<&'static str>,
}

#[derive(Clone, Copy)]
pub enum Value {
    /// Steps of the clock. Printed in ns.
    Steps(i64),
    Hundredths(u64),
    Number(u64),
}

impl Measured {
    const NEW: Self = Self {
        tries: None,
        earlier: None,
        values: [None; MOST_VALUES],
        took: 0,
        began: 0,
        sent_around: 0,
        turns: 0,
        moves: 0,
        halts: 0,
        wakeups: 0,
        ended_by: "",
        wrong: None,
        wrong_by_time: None,
    };

    /// The shortest and the longest, by the clock of the CPU that has halted. Says how long the shortest was.
    fn halts_of(&mut self, halted: impl Iterator<Item = i64>) -> i64 {
        let (least, most) = halted.fold((i64::MAX, 0), |(least, most), one| {
            (least.min(one), most.max(one))
        });
        self.value("halted_least_ns", Value::Steps(least));
        self.value("halted_most_ns", Value::Steps(most));
        least
    }

    /// One of `Block::series`.
    fn series(&mut self, which: usize) -> &mut Series {
        &mut self.tries.as_mut().expect("the block has single tries")[which]
    }

    fn forget_round(&mut self) {
        self.tries
            .iter_mut()
            .flat_map(|all| all.iter_mut())
            .for_each(Series::forget_round);
    }

    /// The single tries of the rounds before stay.
    fn begin_round(&mut self) {
        self.tries
            .iter_mut()
            .flat_map(|all| all.iter_mut())
            .for_each(Series::begin_round);
        [self.took, self.sent_around] = [0; 2];
        [self.turns, self.moves, self.halts, self.wakeups] = [0; 4];
        self.values = [None; MOST_VALUES];
        self.ended_by = "tries";
        [self.wrong, self.wrong_by_time] = [None; 2];
    }

    fn value(&mut self, name: &'static str, value: Value) {
        let free = self.values.iter_mut().find(|value| value.is_none());
        *free.expect("so many at most") = Some((name, value));
    }

    /// The first reason stays.
    fn check(&mut self, good: bool, reason: &'static str) {
        if !good && self.wrong.is_none() {
            self.wrong = Some(reason);
        }
    }

    /// For what is judged by a time.
    fn check_time(&mut self, good: bool, reason: &'static str) {
        if !good && !cpu::is_emulated() && self.wrong_by_time.is_none() {
            self.wrong_by_time = Some(reason);
        }
    }
}

/// What the kernel counts anyway.
#[derive(Clone, Copy)]
struct Counters {
    time: u64,
    sent: u64,
    received: u64,
    set: u64,
    came: u64,
}

impl Counters {
    const NONE: Self = Self {
        time: 0,
        sent: 0,
        received: 0,
        set: 0,
        came: 0,
    };

    fn now() -> Self {
        let timers = apic::timers();
        Self {
            time: cpu::now(),
            sent: apic::sent_count(),
            received: CPUS.iter().map(|cpu| cpu.received.load(Relaxed)).sum(),
            set: timers.set,
            came: timers.came,
        }
    }

    /// A CPU can take the call at the end of a run after the run is over. What has not come then is lost, and the second
    /// value is `false`. CPUs were away for 171 ms.
    ///
    /// As many as were sent need not come: a CPU that is called again before it has taken the first call is interrupted
    /// once. That can be in each block with more than one CPU, as the last task calls all others when it ends, and one of
    /// them can have been called for a task right before.
    fn when_all_have_come() -> (Self, bool) {
        const LOST_AFTER_US: u64 = 500_000;

        let end = cpu::now() + apic::from_us(LOST_AFTER_US);
        // Who calls a CPU counts that first.
        let have_come = || {
            CPUS.iter()
                .all(|cpu| cpu.calls_seen.load(Acquire) == cpu.calls.load(Acquire))
        };
        while !have_come() && cpu::now() < end {
            core::hint::spin_loop();
        }
        (Self::now(), have_come())
    }

    fn since(self, before: Self) -> Self {
        Self {
            time: self.time - before.time,
            sent: self.sent - before.sent,
            received: self.received - before.received,
            set: self.set - before.set,
            came: self.came - before.came,
        }
    }
}

/// Too large for a stack.
struct Store(UnsafeCell<[(Measured, Counters); MOST_BLOCKS]>);

// SAFETY: only `all` uses it, which the first CPU calls once.
unsafe impl Sync for Store {}

static STORE: Store = Store(UnsafeCell::new(
    [const { (Measured::NEW, Counters::NONE) }; MOST_BLOCKS],
));

/// As large as all other data together, so only for the blocks that have some.
struct AllSeries(UnsafeCell<[[Series; 4]; MOST_SERIES]>);

// SAFETY: as above.
unsafe impl Sync for AllSeries {}

struct AllEarlier(UnsafeCell<[(Measured, Counters); MOST_EARLIER]>);

// SAFETY: as above.
unsafe impl Sync for AllEarlier {}

static EARLIER: AllEarlier = AllEarlier(UnsafeCell::new(
    [const { (Measured::NEW, Counters::NONE) }; MOST_EARLIER],
));

static SERIES: AllSeries = AllSeries(UnsafeCell::new(
    [const { [const { Series::NEW }; 4] }; MOST_SERIES],
));

/// `None` if this is not a boot that measures. Otherwise whether nothing was wrong.
pub fn all() -> Option<bool> {
    let kind = KIND?;
    // SAFETY: called once, by the first CPU.
    let store = unsafe { &mut *STORE.0.get() };
    Some(kind_of_boot(kind, store))
}

fn kind_of_boot(kind: &str, store: &mut [(Measured, Counters); MOST_BLOCKS]) -> bool {
    let blocks: &[&[Block]] = if cfg!(feature = "measure-locks-a") {
        &[
            &alone::CONTROLS,
            &turns::ALONE,
            wakes::SAME,
            lock::A[0],
            lock::A[1],
            lock::A[2],
        ]
    } else if cfg!(feature = "measure-locks-b") {
        &[&alone::CONTROLS, &turns::ALONE, wakes::SAME, lock::B]
    } else if IS_FEWER {
        &[
            &alone::CONTROLS,
            &turns::ALONE,
            wakes::SAME,
            wakes::FEWER,
            lock::FEWER[0],
            lock::FEWER[1],
            &uneven::FEWER,
        ]
    } else if cfg!(feature = "measure-shares") {
        &[
            &alone::CONTROLS,
            &turns::ALONE,
            limit::LIMIT,
            uneven::UNEVEN,
            shares::SHARES,
        ]
    } else {
        &[
            &alone::CONTROLS,
            &turns::ALONE,
            &alone::EXITS,
            &message::BLOCKS,
            &turns::GIVES_UP,
            wakes::WAKES,
            moves::MOVES,
            moves::READ_BACK,
        ]
    };
    // Always first, and in this order. `SAME` too: some of the others need what it finds.
    let has_same = blocks.iter().any(|some| core::ptr::eq(*some, wakes::SAME));
    let controls = alone::CONTROLS.len() + turns::ALONE.len() + usize::from(has_same);
    let fits = |block: &&Block| block.cpus <= wake::there();
    let count = blocks.iter().copied().flatten().filter(fits).count();
    let block = |number: usize| {
        let mut all = blocks.iter().copied().flatten().filter(fits);
        all.nth(number).expect("is there")
    };
    // SAFETY: as in `all`, which is called once.
    let mut series = unsafe { &mut *SERIES.0.get() }.iter_mut();
    // SAFETY: likewise.
    let mut earlier = unsafe { &mut *EARLIER.0.get() }.iter_mut();
    for (number, (measured, _)) in store.iter_mut().enumerate().take(count) {
        if !block(number).series.is_empty() {
            measured.tries = Some(
                series
                    .next()
                    .expect("so many blocks with single tries at most"),
            );
        }
        if block(number).earlier.is_some() {
            measured.earlier = Some(earlier.next().expect("so many second rows at most"));
        }
    }
    let rounds = (0..count)
        .map(|number| block(number).rounds)
        .max()
        .unwrap_or(0);
    let [mut printed, mut failed, mut not_quiet] = [0; 3];
    println!(
        "MEASURE kind={kind} cpus={} turn_us={TURN_US} reference_us={}",
        wake::there(),
        reference::FOR_US
    );
    // So a boot in which all CPUs wait for each other ends by the limit of time.
    println!("ALL_WAIT_REPORT off");

    alone::start();
    let piece = rounds_in_a_piece();
    let begin = cpu::now();
    let all = wake::there();
    let mut half_a_switch = 0;
    let mut before = reference::block(piece, all);
    let mut of_fewer_before = [const { None }; MOST];
    for round in 1..=rounds {
        let mut order: [usize; MOST_BLOCKS] = core::array::from_fn(|place| place);
        mix(&mut order[controls..count]);
        let of_round = || {
            order[..count]
                .iter()
                .copied()
                .filter(|number| block(*number).rounds >= round)
        };
        print!("ORDER round={round} ways=");
        of_round().for_each(|number| print!("{},", Joined(block(number).name)));
        println!();
        let mut again = 0;
        let (speed, of_fewer) = loop {
            let [began, sent] = [cpu::now(), apic::sent_count()];
            let of_fewer: [Option<Reference>; MOST] = core::array::from_fn(|busy| {
                if IS_FEWER && round > 1 {
                    return of_fewer_before[busy];
                }
                let is_asked_for =
                    busy < all && of_round().any(|number| block(number).busy == busy);
                (busy > 0 && is_asked_for).then(|| reference::block(piece, busy))
            });
            for number in of_round() {
                let (measured, counters) = &mut store[number];
                let reference = of(block(number), &before, &of_fewer);
                let conditions = Conditions {
                    work: reference.steps_of_1000_rounds(),
                    speed_of_first: of_fewer[1].as_ref().map_or(0, |reference| reference.speed),
                    half_a_switch,
                };
                one(block(number), measured, counters, &conditions);
                if half_a_switch == 0 && has_same && number == controls - 1 {
                    half_a_switch = measured.series(0).median_of_round().max(0) as u64 / 2;
                    println!("HALF_A_SWITCH ns={}", Ns(half_a_switch as i64));
                }
            }
            of_fewer_before = of_fewer;
            if IS_FEWER {
                // What was found in this one holds for all, and decides nothing.
                for number in of_round() {
                    if let Some(reason) = store[number].0.wrong_by_time {
                        println!("BY_TIME round={round} {}: {reason}", block(number).name);
                    }
                }
                break (before, of_fewer);
            }
            let after = reference::block(piece, all);
            let mut is_quiet = before.is_like(&after, QUIET);
            for number in of_round() {
                if let Some(reason) = store[number].0.wrong_by_time {
                    println!("BY_TIME round={round} {}: {reason}", block(number).name);
                    is_quiet = false;
                }
            }
            // This round once more, and all that come after it. Those at the end are without some of the blocks.
            let to_come = u64::from(rounds - round + 1);
            let [now, sent_until_now] = [cpu::now(), apic::sent_count()];
            let mut time = to_come * now.saturating_sub(began);
            let mut messages = to_come * (sent_until_now - sent);
            for number in of_round() {
                let without_it = u64::from(rounds - block(number).rounds);
                time -= without_it * store[number].1.time;
                messages -= without_it * store[number].1.sent;
            }
            let has_time = now.saturating_sub(begin) + time < apic::from_us(MOST_US);
            let has_messages = sent_until_now + messages < MOST_MESSAGES;
            if is_quiet || again == MOST_AGAIN || !has_time || !has_messages {
                if !is_quiet {
                    println!(
                        "NOT_QUIET round={round} speed_before={} speed_after={}",
                        before.speed, after.speed
                    );
                    not_quiet += 1;
                }
                break (core::mem::replace(&mut before, after), of_fewer);
            }
            again += 1;
            for number in of_round() {
                failed += u32::from(print_wrong(block(number), store[number].0.wrong));
            }
            println!(
                "AGAIN round={round} speed_before={} speed_after={}",
                before.speed, after.speed
            );
            of_round().for_each(|number| store[number].0.forget_round());
            before = after;
        };
        for number in of_round() {
            let (measured, counters) = &mut store[number];
            let reference = of(block(number), &speed, &of_fewer);
            print_round(
                block(number).name,
                block(number),
                measured,
                counters,
                round,
                reference,
            );
            printed += 1;
            if let Some((name, earlier)) = block(number).earlier.zip(measured.earlier.as_mut()) {
                let (measured, counters) = &mut **earlier;
                print_round(name, block(number), measured, counters, round, reference);
                printed += 1;
            }
            failed += u32::from(print_wrong(block(number), measured.wrong));
        }
    }
    for (number, (measured, _)) in store.iter_mut().enumerate().take(count) {
        if let Some(tries) = &mut measured.tries {
            print_all_rounds(block(number), tries);
            printed += 1;
        }
    }
    if IS_FEWER {
        let after = reference::block(piece, all);
        println!(
            "REFERENCE_AFTER speed={} speed_least={} gaps={} gaps_ns={}",
            after.speed,
            after.speed_least,
            after.gaps,
            apic::to_ns(after.gaps_steps)
        );
    }
    let reason = message::is_below_an_exit(|name| {
        let number = (0..count).find(|number| block(*number).name == name)?;
        Some(
            store[number]
                .0
                .tries
                .as_mut()?
                .each_mut()
                .map(Series::median_of_all),
        )
    });
    if let Some(reason) = reason {
        println!("FAILED {reason}");
        failed += 1;
    }
    println!("MEASURE_END rows={printed} failed={failed} not_quiet={not_quiet}");
    failed == 0 && (not_quiet == 0 || cpu::is_emulated())
}

fn of<'a>(
    block: &Block,
    of_all: &'a Reference,
    of_fewer: &'a [Option<Reference>; MOST],
) -> &'a Reference {
    let own = of_fewer.get(block.busy).and_then(Option::as_ref);
    own.unwrap_or(of_all)
}

fn one(block: &Block, measured: &mut Measured, counters: &mut Counters, conditions: &Conditions) {
    println!("BLOCK {}", block.name);
    measured.begin_round();
    let (before, _) = Counters::when_all_have_come();
    if before.sent + block.messages > MOST_MESSAGES {
        measured.check(false, "too many messages in this boot already");
        *counters = Counters::NONE;
        return;
    }
    (block.run)(measured, conditions);
    let (after, have_come) = Counters::when_all_have_come();
    *counters = after.since(before);
    measured.check(
        counters.sent.saturating_sub(measured.sent_around) <= block.messages,
        "more messages than such a block may send",
    );
    measured.check(have_come, "a CPU was called, and no call came");
    // In the whole boot: the second one of two calls can come in the next block.
    measured.check(
        after.sent >= after.received,
        "more messages came than were sent",
    );
    pause_until(before.time + apic::from_us(counters.sent * 1_000_000 / MESSAGES_A_SECOND));
}

/// All CPUs halt.
fn pause_until(end: u64) {
    if cpu::now() >= end {
        return;
    }
    run::on(&[0], "pause", LIMIT_US, &|_| {
        cpu::sleep_until(|| {
            let is_over = cpu::now() >= end;
            // Each time: it can come a little before its time, and then nothing else would end the next halt.
            if !is_over {
                apic::set_timer(end);
            }
            is_over
        });
        cpu::interrupts_on();
    });
}

fn print_round(
    row: &str,
    block: &Block,
    measured: &mut Measured,
    counters: &Counters,
    round: u32,
    reference: &Reference,
) {
    print!("ROW {row} | round={round}");
    for (name, series) in block
        .series
        .iter()
        .zip(measured.tries.iter_mut().flat_map(|all| all.iter_mut()))
    {
        print!(" {name}={}", Ns(series.median_of_round()));
    }
    for (name, value) in measured.values.iter().flatten() {
        match value {
            Value::Steps(steps) => print!(" {name}={}", Ns(*steps)),
            Value::Number(number) => print!(" {name}={number}"),
            Value::Hundredths(value) => print!(" {name}={}.{:02}", value / 100, value % 100),
        }
    }
    println!(
        " us={} turns={} moves={} halts={} sent={} received={} wakeups={} timer_set={} timer_came={} speed={} \
         speed_least={} gaps={} gaps_ns={} ended_by={}",
        apic::to_us(measured.took),
        measured.turns,
        measured.moves,
        measured.halts,
        counters.sent.saturating_sub(measured.sent_around),
        counters.received.saturating_sub(measured.sent_around),
        measured.wakeups,
        counters.set,
        counters.came,
        reference.speed,
        reference.speed_least,
        reference.gaps,
        apic::to_ns(reference.gaps_steps),
        measured.ended_by,
    );
}

/// A round has too few single tries for these.
fn print_all_rounds(block: &Block, tries: &mut [Series; 4]) {
    print!("ROW {} | round=all tries={}", block.name, tries[0].count());
    for (name, series) in block.series.iter().zip(tries.iter_mut()) {
        print!(" {name}={}", Ns(series.median_of_all()));
    }
    let [p90, p99] = [90, 99].map(|hundredths| Ns(tries[0].of_all(hundredths)));
    println!(" p90={p90} p99={p99}");
}

fn print_wrong(block: &Block, wrong: Option<&str>) -> bool {
    if let Some(reason) = wrong {
        println!("FAILED {}: {reason}", block.name);
    }
    wrong.is_some()
}

fn next_by_chance(chance: u64) -> u64 {
    chance.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ chance >> 29
}

/// Each order is as likely as any other. The clock says which one it is.
fn mix(order: &mut [usize]) {
    let mut mixed = cpu::now();
    for last in (1..order.len()).rev() {
        mixed = next_by_chance(mixed);
        order.swap(last, (mixed >> 32) as usize % (last + 1));
    }
}

/// A name without spaces.
struct Joined(&'static str);

impl fmt::Display for Joined {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.split(' ').enumerate().try_for_each(|(place, word)| {
            let between = if place == 0 { "" } else { "/" };
            write!(f, "{between}{word}")
        })
    }
}

/// Steps of the clock, in ns with two digits behind the point. Below 0 if two clocks are further apart than what
/// lay between.
struct Ns(i64);

impl fmt::Display for Ns {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let ps = apic::to_ns(self.0.unsigned_abs() * 1000);
        let sign = if self.0 < 0 { "-" } else { "" };
        write!(f, "{sign}{}.{:02}", ps / 1000, ps % 1000 / 10)
    }
}

/// Of `work`, so that a piece is the same number in all rounds of a boot.
fn rounds_in_a_piece() -> u64 {
    const ROUNDS: u64 = 1_000;

    let steps = (0..100).map(|_| {
        let begin = cpu::now_in_order();
        work(ROUNDS);
        cpu::now_in_order() - begin
    });
    (ROUNDS * apic::from_us(reference::PIECE_US) / steps.min().unwrap_or(1).max(1)).max(1)
}

/// Multiplications in a round of `work`.
const IN_A_ROUND: u64 = 4;

/// So many rounds that touch no memory. Each multiplication has to wait for the product of the one before, so that
/// the time is theirs, and the loop begins with a line, wherever it is called from.
fn work(rounds: u64) {
    if rounds > 0 {
        // SAFETY: only registers.
        unsafe {
            asm!(
                ".balign 64",
                "2:",
                "imul {product}, {product}",
                "imul {product}, {product}",
                "imul {product}, {product}",
                "imul {product}, {product}",
                "dec {rounds}",
                "jnz 2b",
                product = inout(reg) 3_u64 => _,
                rounds = inout(reg) rounds => _,
                options(nomem, nostack)
            );
        }
    }
}
