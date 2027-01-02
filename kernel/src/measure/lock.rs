// SPDX-License-Identifier: GPL-2.0-or-later
//! Tasks that want one lock again and again. Who does not get it sleeps, looks at it in a loop, or does first the one and
//! then the other.

use core::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use smp_scheduling::Calls;
use smp_scheduling::sleeping::handed;
use smp_scheduling::way::{OneQueue, Queues, Taking, Way};

use super::turns::{During, Ends, Own, block, named};
use super::{Block, Conditions, Measured, QUIET, TURN_US, Value, work};
use crate::apic;
use crate::cpu::{self, InterruptsOff, MOST};
use crate::tasks::{self, OneQueueAgain, Sharing, TASKS, TakingAgain};
use crate::tries::sleeping::{Lock, give_back, take};

/// Of `work`, between two looks whether the time is over.
const PIECE_NS: u64 = 10_000;
/// For so long a task computes that never wants the lock, and then it gives up.
const COMPUTES_NS: u64 = 20_000;
/// A CPU adds up what all have sent only when it has sent so many itself.
const LOOKS_EVERY: u64 = 8;

/// What a task does that does not get the lock at once.
#[derive(Clone, Copy, PartialEq)]
enum Waits {
    Sleeps,
    Loops,
    /// Loops for so long, and then it sleeps.
    HalfASwitch,
    /// If nobody else does. Otherwise it sleeps.
    OneLoops,
}

impl Waits {
    const fn name(self) -> &'static str {
        match self {
            Self::Sleeps => "sleeps",
            Self::Loops => "loops",
            Self::HalfASwitch => "half_a_switch",
            Self::OneLoops => "one_loops",
        }
    }
}

const fn name_of(handed: u8) -> &'static str {
    match handed {
        handed::ALWAYS => "always",
        handed::AFTER_ONE => "after_one",
        _ => "free",
    }
}

/// Whether the word in a row is this name, or the second one for the same.
const fn is_named(word: &str, name: &str) -> bool {
    let [word, name, again] = [word.as_bytes(), name.as_bytes(), b"_again"];
    let mut place = 0;
    while place < word.len() {
        let expected = if place < name.len() {
            name[place]
        } else if place - name.len() < again.len() {
            again[place - name.len()]
        } else {
            return false;
        };
        if word[place] != expected {
            return false;
        }
        place += 1;
    }
    word.len() == name.len() || word.len() == name.len() + again.len()
}

#[derive(Clone, Copy)]
struct Setting {
    waits: Waits,
    /// All, and those among them that only compute.
    tasks: usize,
    computing: usize,
    work_ns: u64,
    outside_ns: u64,
    for_us: u64,
    most_sent: u64,
    /// The longest wait instead of the time of a turn: that takes two looks at the clock in each.
    longest: bool,
}

/// What one task has had.
struct Had {
    /// With the lock, and the work behind it done to its end before the time was over.
    turns: AtomicU64,
    at_once: AtomicU64,
    after_loop: AtomicU64,
    after_sleep: AtomicU64,
    /// Of these, how often it was woken, and how often it lost its CPU while it had the lock.
    woken: AtomicU64,
    cut_off: AtomicU64,
    /// Behind the end as well.
    all: AtomicU64,
    all_woken: AtomicU64,
    most_woken: AtomicU64,
    longest: AtomicU64,
    /// Rounds of `work`.
    worked: AtomicU64,
}

impl Had {
    const fn new() -> Self {
        Self {
            turns: AtomicU64::new(0),
            at_once: AtomicU64::new(0),
            after_loop: AtomicU64::new(0),
            after_sleep: AtomicU64::new(0),
            woken: AtomicU64::new(0),
            cut_off: AtomicU64::new(0),
            all: AtomicU64::new(0),
            all_woken: AtomicU64::new(0),
            most_woken: AtomicU64::new(0),
            longest: AtomicU64::new(0),
            worked: AtomicU64::new(0),
        }
    }
}

/// What those that loop write. How many do is counted only for the longest wait: that is a locked instruction on a line of
/// all, and the last one comes when the task has the lock.
#[repr(align(128))]
struct Looping {
    now: AtomicU64,
    most: AtomicU64,
    one: AtomicBool,
}

/// How a task has got the lock.
enum Got {
    AtOnce,
    AfterLoop,
    /// It was woken so often.
    AfterSleep(u64),
}

fn takes<W: Sharing, const HANDED: u8>(
    lock: &Lock<W, HANDED>,
    waits: Waits,
    loops_for: u64,
    looping: &Looping,
    counts: bool,
) -> Got {
    let is_taken = || {
        let mut has = false;
        tasks::act::<W>(|me| {
            has = lock.take_if_free(me);
            Calls::NOBODY
        });
        has
    };
    if waits != Waits::Sleeps {
        if is_taken() {
            return Got::AtOnce;
        }
        let may_loop = waits != Waits::OneLoops
            || !looping.one.load(Relaxed) && !looping.one.swap(true, Acquire);
        if may_loop {
            if counts {
                let now = looping.now.fetch_add(1, Relaxed) + 1;
                looping.most.fetch_max(now, Relaxed);
            }
            let end = cpu::now().saturating_add(loops_for);
            let mut has = false;
            while !has && cpu::now() < end {
                core::hint::spin_loop();
                has = is_taken();
            }
            if counts {
                looping.now.fetch_sub(1, Relaxed);
            }
            if waits == Waits::OneLoops {
                looping.one.store(false, Release);
            }
            if has {
                return Got::AfterLoop;
            }
        }
    }
    match take::<W, HANDED>(lock) {
        0 if waits == Waits::HalfASwitch => Got::AfterLoop,
        0 => Got::AtOnce,
        woken => Got::AfterSleep(woken),
    }
}

/// Says how many rounds it has done. Fewer than asked for if the time of the block is over.
fn works(during: &During, rounds: u64, piece: u64) -> u64 {
    let mut left = rounds;
    while left > 0 && during.goes_on() {
        let now = left.min(piece);
        work(now);
        left -= now;
    }
    rounds - left
}

fn ends_after_messages(during: &During, most: u64, looked: &[Own; MOST]) {
    let _off = InterruptsOff::new();
    let here = cpu::this();
    let sent = here.sent.load(Relaxed);
    let looked = &looked[here.number()].0;
    if sent - looked.load(Relaxed) < LOOKS_EVERY {
        return;
    }
    looked.store(sent, Relaxed);
    if during.goes_on() && during.sent_so_far() >= most {
        during.ends_by_messages();
    }
}

fn lock<W: Sharing, const HANDED: u8>(
    measured: &mut Measured,
    conditions: &Conditions,
    setting: &Setting,
) {
    let cpus = crate::wake::there();
    let wanting = setting.tasks - setting.computing;
    let rounds = |ns: u64| conditions.rounds_in(ns);
    let [inside, outside] = [setting.work_ns, setting.outside_ns].map(rounds);
    let [piece, computes] = [PIECE_NS, COMPUTES_NS].map(|ns| rounds(ns).max(1));
    let loops_for = match setting.waits {
        Waits::HalfASwitch => conditions.half_a_switch,
        _ => u64::MAX,
    };
    measured.check(loops_for > 0, "it is not known how long half a switch is");

    let lock = Lock::<W, HANDED>::NEW;
    // Read before the work and written after it. Two that have the lock together lose a turn.
    let behind_it = Own::new();
    let looping = Looping {
        now: AtomicU64::new(0),
        most: AtomicU64::new(0),
        one: AtomicBool::new(false),
    };
    let each = [const { Had::new() }; TASKS];
    let looked = Own::each();
    // When the first task of each CPU has begun, and for how long that CPU had halted before.
    let [began, halted_before] = [Own::each(), Own::each()];
    block::<W>(
        measured,
        [cpus, setting.tasks],
        TURN_US,
        Ends::AfterUsOrMessages(setting.for_us),
        |during, task| {
            {
                let _off = InterruptsOff::new();
                let here = cpu::this().number();
                if began[here].0.load(Relaxed) == 0 {
                    began[here].0.store(cpu::now(), Relaxed);
                    halted_before[here].0.store(tasks::halted(here), Relaxed);
                }
            }
            let had = &each[task];
            let mut worked = 0;
            if task >= wanting {
                while during.goes_on() {
                    worked += works(during, computes, piece);
                    tasks::give_up::<W>();
                }
                had.worked.store(worked, Relaxed);
                return;
            }
            let [mut turns, mut at_once, mut after_loop, mut after_sleep] = [0; 4];
            let [mut woken, mut cut_off, mut all, mut all_woken] = [0; 4];
            let [mut most_woken, mut longest] = [0_u64; 2];
            while during.goes_on() {
                worked += works(during, outside, piece);
                if !during.goes_on() {
                    break;
                }
                let asked = if setting.longest { cpu::now() } else { 0 };
                let got =
                    takes::<W, HANDED>(&lock, setting.waits, loops_for, &looping, setting.longest);
                if setting.longest {
                    longest = longest.max(cpu::now().saturating_sub(asked));
                }
                let before = behind_it.0.load(Relaxed);
                let cuts = tasks::cuts_of(task);
                let done = works(during, inside, piece);
                let is_cut_off = tasks::cuts_of(task) != cuts;
                behind_it.0.store(before + 1, Relaxed);
                give_back::<W, HANDED>(&lock);

                worked += done;
                all += 1;
                let slept = match got {
                    Got::AfterSleep(slept) => slept,
                    _ => 0,
                };
                all_woken += slept;
                most_woken = most_woken.max(slept);
                if done == inside {
                    turns += 1;
                    woken += slept;
                    cut_off += u64::from(is_cut_off);
                    *match got {
                        Got::AtOnce => &mut at_once,
                        Got::AfterLoop => &mut after_loop,
                        Got::AfterSleep(_) => &mut after_sleep,
                    } += 1;
                }
                ends_after_messages(during, setting.most_sent, &looked);
            }
            for (word, value) in [
                (&had.turns, turns),
                (&had.at_once, at_once),
                (&had.after_loop, after_loop),
                (&had.after_sleep, after_sleep),
                (&had.woken, woken),
                (&had.cut_off, cut_off),
                (&had.all, all),
                (&had.all_woken, all_woken),
                (&had.most_woken, most_woken),
                (&had.longest, longest),
                (&had.worked, worked),
            ] {
                word.store(value, Relaxed);
            }
        },
    );

    let sum =
        |of: fn(&Had) -> &AtomicU64| -> u64 { each.iter().map(|had| of(had).load(Relaxed)).sum() };
    let most = |of: fn(&Had) -> &AtomicU64| -> u64 {
        let all = each.iter().map(|had| of(had).load(Relaxed));
        all.max().unwrap_or(0)
    };
    let most_looping = looping.most.into_inner();
    measured.turns = sum(|had| &had.turns);
    measured.wakeups = sum(|had| &had.woken);
    let [all, all_woken] = [sum(|had| &had.all), sum(|had| &had.all_woken)];
    measured.check(
        behind_it.0.into_inner() == all,
        "two tasks have had the lock together",
    );
    measured.check(
        all_woken <= all,
        "more were woken than the lock was given back",
    );
    let most_woken = match HANDED {
        handed::ALWAYS => 1,
        handed::AFTER_ONE => 2,
        _ => u64::MAX,
    };
    measured.check(
        most(|had| &had.most_woken) <= most_woken,
        "the lock was not handed over to one that was woken",
    );
    if setting.waits == Waits::Loops {
        measured.check(all_woken == 0, "a task was woken, and all only loop");
        // A CPU without a task halts once.
        let without = cpus.saturating_sub(setting.tasks) as u64;
        measured.check(
            measured.halts <= without,
            "a CPU has halted, and all only loop",
        );
    }
    measured.check(
        setting.waits != Waits::OneLoops || most_looping <= 1,
        "more than one has looped",
    );
    // Nothing takes the task that computes from a CPU that is never without work.
    measured.check(
        setting.computing < cpus || matches!(W::Way::QUEUES, Queues::One) || measured.halts == 0,
        "a CPU has halted beside a task that computes",
    );
    // Where nearly all sleep, the one that has the lock is almost alone.
    let least = measured.turns * conditions.least_steps_of(inside);
    measured.check_time(
        least * 100 <= measured.took * (100 + QUIET),
        "more work behind the lock than time",
    );
    if setting.longest {
        measured.value("longest_ns", Value::Steps(most(|had| &had.longest) as i64));
        measured.value("most_looping", Value::Number(most_looping));
        return;
    }

    let turns = measured.turns.max(1);
    let time = apic::to_ns(measured.took * 100);
    measured.value("ns", Value::Hundredths(time / turns));
    // All CPUs are awake again, so what each has halted is a sum by its own clock, and so is the time it was there.
    let waited: i64 = (0..cpus)
        .map(|cpu| {
            let [began, before] =
                [&began, &halted_before].map(|each| each[cpu].0.load(Relaxed) as i64);
            let began = if began == 0 {
                tasks::came(cpu) as i64
            } else {
                began
            };
            (tasks::went(cpu) as i64 - began) - (tasks::halted(cpu) as i64 - before)
        })
        .sum();
    let worked = sum(|had| &had.worked) * conditions.work / 1000;
    measured.value("waiting_ns", Value::Steps(waited - worked as i64));
    let parts = each[..wanting].iter().map(|had| had.turns.load(Relaxed));
    let part =
        |one: Option<u64>| Value::Hundredths(100 * 100 * one.unwrap_or(0) * wanting as u64 / turns);
    measured.value("task_least", part(parts.clone().min()));
    measured.value("task_most", part(parts.max()));
    for (name, number) in [
        ("at_once", sum(|had| &had.at_once)),
        ("after_loop", sum(|had| &had.after_loop)),
        ("after_sleep", sum(|had| &had.after_sleep)),
        ("cut_off", sum(|had| &had.cut_off)),
    ] {
        measured.value(name, Value::Number(number));
    }
}

const fn of(name: &'static str, rounds: u32, setting: &Setting, run: Run) -> Block {
    Block {
        name,
        rounds,
        cpus: MOST,
        busy: 0,
        series: &[],
        earlier: None,
        // Some CPUs have sent without having looked, and those that still wait are woken behind the end.
        messages: setting.most_sent + 200,
        run,
    }
}

type Run = fn(&mut Measured, &Conditions);

const fn short(waits: Waits, tasks: usize, work_ns: u64, outside_ns: u64) -> Setting {
    Setting {
        waits,
        tasks,
        computing: 0,
        work_ns,
        outside_ns,
        for_us: if work_ns < 1_000_000 { 10_000 } else { 100_000 },
        most_sent: 400,
        longest: false,
    }
}

const fn longest(waits: Waits, tasks: usize, work_ns: u64, outside_ns: u64) -> Setting {
    Setting {
        longest: true,
        ..short(waits, tasks, work_ns, outside_ns)
    }
}

/// With fewer real CPUs than the machine has one of them is away for ms at once.
const fn long<const COMPUTING: usize>(
    waits: Waits,
    tasks: usize,
    work_ns: u64,
    outside_ns: u64,
) -> Setting {
    Setting {
        computing: COMPUTING,
        for_us: 500_000,
        most_sent: 5_000,
        ..short(waits, tasks, work_ns, outside_ns)
    }
}

/// `$code` is the way whose queues and code it has: for a second name not those of the first one.
macro_rules! row {
    (
        $kind:literal $setting:expr, $way:ty as $code:ty: $name:literal, $rounds:literal,
        $waits:literal $form:ident, $handed:literal $hand:ident,
        $tasks:literal, $work:literal, $outside:literal $(, $more:literal)?
    ) => {{
        const SETTING: Setting = $setting(Waits::$form, $tasks, $work, $outside);
        const {
            assert!(
                is_named($waits, Waits::$form.name()) && is_named($handed, name_of(handed::$hand)),
                "the row has the name of another lock"
            );
        }
        of(
            named::<$way>($name, concat!(
                $kind, " waits=", $waits, " handed=", $handed, " way=", $name, " tasks=", $tasks,
                " work=", $work, " outside=", $outside $(, $more)?
            )),
            $rounds,
            &SETTING,
            |measured, conditions| {
                lock::<$code, { handed::$hand }>(measured, conditions, &SETTING)
            },
        )
    }};
}

/// The forms and the second name of the first one, with both kinds of queue.
macro_rules! forms {
    ($setting:expr, $rounds:literal, $($rest:tt)+) => {
        [
            row!("LOCK" $setting, OneQueue as OneQueue: "one_queue", $rounds, "sleeps" Sleeps, "free" NEVER, $($rest)+),
            row!("LOCK" $setting, OneQueue as OneQueueAgain: "one_queue", $rounds, "sleeps_again" Sleeps, "free" NEVER, $($rest)+),
            row!("LOCK" $setting, OneQueue as OneQueue: "one_queue", $rounds, "loops" Loops, "free" NEVER, $($rest)+),
            row!("LOCK" $setting, OneQueue as OneQueue: "one_queue", $rounds, "half_a_switch" HalfASwitch, "free" NEVER, $($rest)+),
            row!("LOCK" $setting, OneQueue as OneQueue: "one_queue", $rounds, "one_loops" OneLoops, "free" NEVER, $($rest)+),
            row!("LOCK" $setting, Taking as Taking: "taking", $rounds, "sleeps" Sleeps, "free" NEVER, $($rest)+),
            row!("LOCK" $setting, Taking as TakingAgain: "taking", $rounds, "sleeps_again" Sleeps, "free" NEVER, $($rest)+),
            row!("LOCK" $setting, Taking as Taking: "taking", $rounds, "loops" Loops, "free" NEVER, $($rest)+),
            row!("LOCK" $setting, Taking as Taking: "taking", $rounds, "half_a_switch" HalfASwitch, "free" NEVER, $($rest)+),
            row!("LOCK" $setting, Taking as Taking: "taking", $rounds, "one_loops" OneLoops, "free" NEVER, $($rest)+),
        ]
    };
}

macro_rules! handed_over {
    ($($rest:tt)+) => {
        [
            row!("LOCK" short, OneQueue as OneQueue: "one_queue", 5, "sleeps" Sleeps, "after_one" AFTER_ONE, $($rest)+),
            row!("LOCK" short, OneQueue as OneQueue: "one_queue", 5, "sleeps" Sleeps, "always" ALWAYS, $($rest)+),
            row!("LOCK" short, Taking as Taking: "taking", 5, "sleeps" Sleeps, "after_one" AFTER_ONE, $($rest)+),
            row!("LOCK" short, Taking as Taking: "taking", 5, "sleeps" Sleeps, "always" ALWAYS, $($rest)+),
        ]
    };
}

macro_rules! longest {
    ($($way:ty: $name:literal)+) => {
        [$([
            row!("LOCK_LONGEST" longest, $way as $way: $name, 5, "sleeps" Sleeps, "free" NEVER, 32, 10000, 40000),
            row!("LOCK_LONGEST" longest, $way as $way: $name, 5, "loops" Loops, "free" NEVER, 32, 10000, 40000),
            row!("LOCK_LONGEST" longest, $way as $way: $name, 5, "half_a_switch" HalfASwitch, "free" NEVER, 32, 10000, 40000),
            row!("LOCK_LONGEST" longest, $way as $way: $name, 5, "one_loops" OneLoops, "free" NEVER, 32, 10000, 40000),
            row!("LOCK_LONGEST" longest, $way as $way: $name, 5, "sleeps" Sleeps, "after_one" AFTER_ONE, 32, 10000, 40000),
            row!("LOCK_LONGEST" longest, $way as $way: $name, 5, "sleeps" Sleeps, "always" ALWAYS, 32, 10000, 40000),
        ]),+]
    };
}

const FORMS_A: [[Block; 10]; 5] = [
    forms!(short, 5, 32, 100, 400),
    forms!(short, 5, 32, 1000, 4000),
    forms!(short, 5, 32, 10000, 40000),
    forms!(short, 5, 32, 100000, 400000),
    forms!(short, 2, 32, 1000000, 4000000),
];
const HANDED_A: [[Block; 4]; 3] = [
    handed_over!(32, 1000, 4000),
    handed_over!(32, 10000, 40000),
    handed_over!(32, 100000, 400000),
];
const LONGEST_A: [[Block; 6]; 2] = longest! {
    OneQueue: "one_queue"
    Taking: "taking"
};
/// 32 tasks with work outside the lock too, each way to give it back, and the longest wait.
pub const A: [&[Block]; 3] = [
    FORMS_A.as_flattened(),
    HANDED_A.as_flattened(),
    LONGEST_A.as_flattened(),
];

const FORMS_B: [[Block; 10]; 7] = [
    forms!(short, 5, 32, 1000, 0),
    forms!(short, 5, 32, 10000, 0),
    forms!(short, 5, 32, 100000, 0),
    forms!(short, 5, 2, 10000, 40000),
    forms!(short, 5, 4, 10000, 40000),
    forms!(short, 5, 8, 10000, 40000),
    forms!(short, 5, 16, 10000, 40000),
];
/// Nothing outside the lock, and fewer tasks.
pub const B: &[Block] = FORMS_B.as_flattened();

const FORMS_FEWER: [[Block; 10]; 2] = [
    forms!(long::<0>, 1, 8, 10000, 40000, " computing=0"),
    forms!(long::<0>, 1, 32, 10000, 40000, " computing=0"),
];
const HANDED_FEWER: [Block; 8] = [
    row!("LOCK" long::<0>, OneQueue as OneQueue: "one_queue", 1, "sleeps" Sleeps, "always" ALWAYS, 32, 10000, 40000, " computing=0"),
    row!("LOCK" long::<0>, Taking as Taking: "taking", 1, "sleeps" Sleeps, "always" ALWAYS, 32, 10000, 40000, " computing=0"),
    row!("LOCK" long::<0>, Taking as TakingAgain: "taking", 1, "sleeps" Sleeps, "always_again" ALWAYS, 32, 10000, 40000, " computing=0"),
    row!("LOCK" long::<8>, OneQueue as OneQueue: "one_queue", 1, "sleeps" Sleeps, "free" NEVER, 32, 10000, 40000, " computing=8"),
    row!("LOCK" long::<8>, OneQueue as OneQueue: "one_queue", 1, "sleeps" Sleeps, "always" ALWAYS, 32, 10000, 40000, " computing=8"),
    row!("LOCK" long::<8>, Taking as Taking: "taking", 1, "sleeps" Sleeps, "free" NEVER, 32, 10000, 40000, " computing=8"),
    row!("LOCK" long::<8>, Taking as Taking: "taking", 1, "sleeps" Sleeps, "always" ALWAYS, 32, 10000, 40000, " computing=8"),
    row!("LOCK" long::<8>, Taking as TakingAgain: "taking", 1, "sleeps" Sleeps, "always_again" ALWAYS, 32, 10000, 40000, " computing=8"),
];
pub const FEWER: [&[Block]; 2] = [FORMS_FEWER.as_flattened(), &HANDED_FEWER];
