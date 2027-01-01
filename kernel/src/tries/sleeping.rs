// SPDX-License-Identifier: GPL-2.0-or-later
//! Tasks that wait for a lock, or for something that is counted, and sleep meanwhile.

use core::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

use smp_locks::memory::Real;
use smp_scheduling::Calls;
use smp_scheduling::sleeping::{Count, SleepingLock, handed};
use smp_scheduling::way::{OneQueue, Taking};

use super::meeting::{ENOUGH, work};
use super::{LIMIT_US, Tries, counts, steps};
use crate::tasks::{self, NO_END, QueueLock, Sharing, ShowsRunning, TASKS, Watched};
use crate::{apic, cpu, wake};

pub type Lock<const HANDED: u8> = SleepingLock<Real, QueueLock, { cpu::MOST }, HANDED>;

pub fn all(tries: &mut Tries) {
    for cpus in counts() {
        for tasks in [2, cpus + 1, TASKS]
            .into_iter()
            .skip(usize::from(cpus == 1))
        {
            with_each_form::<Watched<OneQueue>>(tries, cpus, tasks);
            with_each_form::<Watched<Taking>>(tries, cpus, tasks);
        }
        additions::<Watched<OneQueue>, { handed::NEVER }>(tries, cpus, TASKS, false);
        counted(tries, cpus);
    }
    steps::with_locks(tries);
    // Nothing of this is `Watched`, so it comes last.
    if wake::there() > 1 {
        for holder in [Holder::GivesBack, Holder::Sleeps] {
            for sees in [true, false] {
                loops_then_sleeps(tries, holder, sees);
            }
        }
    }
}

fn with_each_form<W: Sharing>(tries: &mut Tries, cpus: usize, tasks: usize) {
    additions::<W, { handed::NEVER }>(tries, cpus, tasks, true);
    additions::<W, { handed::ALWAYS }>(tries, cpus, tasks, true);
    additions::<W, { handed::AFTER_ONE }>(tries, cpus, tasks, true);
}

/// Comes back when the running task has the lock, and says how often it has slept for that.
pub fn take<W: Sharing, const HANDED: u8>(lock: &Lock<HANDED>) -> u64 {
    for slept in 0.. {
        let mut has = false;
        tasks::act::<W>(|me| {
            has = lock.take(me);
            Calls::NOBODY
        });
        if has {
            return slept;
        }
        tasks::sleep::<W>();
    }
    unreachable!()
}

pub fn give_back<W: Sharing, const HANDED: u8>(lock: &Lock<HANDED>) {
    tasks::act::<W>(|me| lock.give_back(me));
}

/// Tasks add to a number that is read and written in two steps. Now and then one sleeps between the two, or
/// stays there until its turn is over. Without the lock that loses additions.
///
/// When all others wait for the lock nobody is ready, and then the timer takes the CPU from nobody. So with many
/// tasks some never ask for the lock and only work, as many as there are CPUs.
fn additions<W: Sharing, const HANDED: u8>(
    tries: &mut Tries,
    cpus: usize,
    tasks: usize,
    locks: bool,
) {
    const TURN_US: u64 = 200;
    const WORKS_FOR_US: u64 = 20;

    let only_work = if tasks == TASKS { cpus } else { 0 };
    let adding = tasks - only_work;
    let each = 3200 / adding as u64;

    let lock = Lock::<HANDED>::NEW;
    let number = AtomicU64::new(0);
    let done = AtomicUsize::new(0);
    let [slept, most_slept, most_passed, cut_off] = [const { AtomicU64::new(0) }; 4];
    let ran = tasks::on::<W>(cpus, tasks, "additions", LIMIT_US, TURN_US, &|task| {
        let works_for = |us| {
            let end = cpu::now() + apic::from_us(us);
            move || cpu::now() < end
        };
        if task >= adding {
            while done.load(Relaxed) < adding {
                let goes_on = works_for(WORKS_FOR_US);
                while goes_on() {
                    core::hint::spin_loop();
                }
                tasks::give_up::<W>();
            }
            return;
        }
        for round in 1..=each {
            let asked = number.load(Relaxed);
            if locks {
                let times = take::<W, HANDED>(&lock);
                slept.fetch_add(times, Relaxed);
                most_slept.fetch_max(times, Relaxed);
            }
            let cuts = tasks::cuts_of(task);
            let old = number.load(Relaxed);
            // The others that had it since this one asked.
            most_passed.fetch_max(old.saturating_sub(asked), Relaxed);
            match (round + task as u64) % 64 {
                0 => tasks::sleep_until::<W>(cpu::now() + apic::from_us(20)),
                32 if only_work > 0 => {
                    let goes_on = works_for(5 * TURN_US);
                    while tasks::cuts_of(task) == cuts && goes_on() {
                        core::hint::spin_loop();
                    }
                }
                _ => work(200),
            }
            number.store(old + 1, Relaxed);
            cut_off.fetch_add(u64::from(tasks::cuts_of(task) != cuts), Relaxed);
            if locks {
                give_back::<W, HANDED>(&lock);
            }
        }
        done.fetch_add(1, Relaxed);
    });
    let [number, slept, most_slept, most_passed, cut_off] =
        [number, slept, most_slept, most_passed, cut_off].map(AtomicU64::into_inner);
    let wanted = each * adding as u64;
    // How often a task may sleep for one turn.
    let (how, most) = match (locks, HANDED) {
        (false, _) => ("no_lock", 0),
        (_, handed::ALWAYS) => ("handed_over", 1),
        (_, handed::AFTER_ONE) => ("handed_over_after_one", 2),
        _ => ("free_for_anybody", u64::MAX),
    };
    // Without the lock two can write the same number, but none writes one that is too large.
    let lost = wanted - number;
    print!(
        "ADDITIONS how={how} way={} cpus={cpus} tasks={tasks} only_work={only_work} ended={} \
         turns_with_it={wanted} lost={lost} slept={slept} most_for_one_turn={most_slept} \
         most_passed={most_passed} cuts={} holder_cut_off={cut_off} halts={}",
        W::NAME,
        ran.ended,
        ran.cuts,
        ran.halts
    );
    let lost_fits = if locks { lost == 0 } else { lost >= ENOUGH };
    let was_cut_off = only_work == 0 || cut_off >= ENOUGH;
    tries.ends(ran.ended == tasks && lost_fits && most_slept <= most && was_cut_off);
}

/// Half of the tasks take what the other half and the timers give. So many are given as are taken.
fn counted(tries: &mut Tries, cpus: usize) {
    type W = Watched<OneQueue>;
    const BY_TIMERS: u64 = 400;
    const EACH: u64 = 100;
    const PAIRS: u64 = TASKS as u64 / 2;

    let count = Count::<Real, QueueLock, { cpu::MOST }>::NEW;
    let [given, taken, by_timers] = [const { AtomicU64::new(0) }; 3];
    let give = || {
        given.fetch_add(1, Relaxed);
        tasks::act::<W>(|me| count.give(me));
    };
    let timer = || {
        if by_timers.fetch_add(1, Relaxed) < BY_TIMERS {
            give();
        }
    };
    let ran = tasks::interrupted(20, &timer, || {
        tasks::on::<W>(cpus, TASKS, "counted", LIMIT_US, NO_END, &|task| {
            if task as u64 >= PAIRS {
                for _ in 0..EACH {
                    give();
                    tasks::give_up::<W>();
                }
                return;
            }
            for _ in 0..EACH + BY_TIMERS / PAIRS {
                let mut has = false;
                while !has {
                    tasks::act::<W>(|me| {
                        has = count.take(me);
                        Calls::NOBODY
                    });
                    if !has {
                        tasks::sleep::<W>();
                    }
                }
                taken.fetch_add(1, Relaxed);
            }
        })
    });
    let [given, taken] = [given, taken].map(AtomicU64::into_inner);
    print!(
        "COUNTED way={} cpus={cpus} tasks={TASKS} ended={} given={given} taken={taken} halts={}",
        W::NAME,
        ran.ended,
        ran.halts
    );
    tries.ends(ran.ended == TASKS && given == taken);
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Holder {
    /// After a while, and runs until then.
    GivesBack,
    /// Until long after the other one has given up looking.
    Sleeps,
}

/// One task has the lock, another one on another CPU looks in a loop whether it is free, for a while at
/// most, and then sleeps. If it can see that the holder does not run, it need not look any longer.
fn loops_then_sleeps(tries: &mut Tries, holder: Holder, sees: bool) {
    type W = ShowsRunning;
    const ROUNDS: u64 = 20;
    const LOOPS_FOR_US: u64 = 200;
    const HOLDS_US: u64 = 20;
    const SLEEPS_US: u64 = 600;

    if !tries.may_run::<W>() {
        return;
    }
    let lock = Lock::<{ handed::NEVER }>::NEW;
    let round_of = [const { AtomicUsize::new(0) }; 2];
    let [looks, slept] = [const { AtomicU64::new(0) }; 2];
    let has_it = AtomicBool::new(false);
    let ran = tasks::on::<W>(2, 2, "loops_then_sleeps", LIMIT_US, NO_END, &|task| {
        for round in 1..=ROUNDS as usize {
            let halts = tasks::halt_count();
            round_of[task].store(round, Release);
            while round_of[task ^ 1].load(Acquire) < round {
                core::hint::spin_loop();
            }
            if task == 0 {
                take::<W, { handed::NEVER }>(&lock);
                has_it.store(true, Release);
                if holder == Holder::Sleeps {
                    tasks::sleep_until::<W>(cpu::now() + apic::from_us(SLEEPS_US));
                } else {
                    let end = cpu::now() + apic::from_us(HOLDS_US);
                    while cpu::now() < end {
                        core::hint::spin_loop();
                    }
                }
                give_back::<W, { handed::NEVER }>(&lock);
                continue;
            }
            while !has_it.swap(false, Acquire) {
                core::hint::spin_loop();
            }
            // The holder sleeps when its CPU has halted.
            while holder == Holder::Sleeps && tasks::halt_count() == halts {
                core::hint::spin_loop();
            }
            let end = cpu::now() + apic::from_us(LOOPS_FOR_US);
            let mut has = false;
            loop {
                let mut is_worth_it = true;
                tasks::act::<W>(|me| {
                    has = lock.try_take(me);
                    is_worth_it = !sees || lock.holder_runs(me);
                    Calls::NOBODY
                });
                looks.fetch_add(1, Relaxed);
                if has || !is_worth_it || cpu::now() > end {
                    break;
                }
                core::hint::spin_loop();
            }
            if !has {
                slept.fetch_add(take::<W, { handed::NEVER }>(&lock), Relaxed);
            }
            give_back::<W, { handed::NEVER }>(&lock);
        }
    });
    let [looks, slept] = [looks, slept].map(AtomicU64::into_inner);
    print!(
        "LOOPS_THEN_SLEEPS way={} holder={holder:?} sees_whether_it_runs={sees} ended={} rounds={ROUNDS} \
         looks={looks} slept={slept}",
        W::NAME,
        ran.ended
    );
    let fits = match (holder, sees) {
        (Holder::GivesBack, _) => slept < ROUNDS / 2,
        (_, true) => looks <= 2 * ROUNDS && slept >= ROUNDS / 2,
        (_, false) => looks > 2 * ROUNDS && slept >= ROUNDS / 2,
    };
    tries.ends(ran.ended == 2 && fits);
}
