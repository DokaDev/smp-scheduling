// SPDX-License-Identifier: GPL-2.0-or-later
//! Tasks that wait for a lock, or for something that is counted, and sleep meanwhile.

use core::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};

use smp_locks::memory::Real;
use smp_scheduling::Calls;
use smp_scheduling::sleeping::{Count, SleepingLock, handed};
use smp_scheduling::way::{OneQueue, Taking};

use super::meeting::{ENOUGH, NO_ANSWER_US, work};
use super::{LIMIT_US, Tries, counts, steps};
use crate::tasks::{self, NO_END, QueueLock, Sharing, ShowsRunning, TASKS, Watched};
use crate::{apic, cpu, wake};

pub type Lock<W, const HANDED: u8> =
    SleepingLock<Real, <W as Sharing>::QueueLock, { cpu::MOST }, HANDED>;
type OneWatched = Watched<OneQueue>;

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
        if cpus > 1 {
            counted_without_timers(tries, cpus);
        }
    }
    steps::with_locks(tries);
    if wake::there() > 2 {
        for if_free in [true, false] {
            loops_beside_a_sleeper::<{ handed::NEVER }>(tries, if_free);
        }
        loops_beside_a_sleeper::<{ handed::ALWAYS }>(tries, true);
        loops_beside_a_sleeper::<{ handed::AFTER_ONE }>(tries, true);
    }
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
pub fn take<W: Sharing, const HANDED: u8>(lock: &Lock<W, HANDED>) -> u64 {
    take_and::<W, HANDED>(lock, || ())
}

/// The same. `waits` comes each time that the task is in the list, before it sleeps, with interrupts off: otherwise
/// its turn could end in between.
fn take_and<W: Sharing, const HANDED: u8>(lock: &Lock<W, HANDED>, mut waits: impl FnMut()) -> u64 {
    for slept in 0.. {
        let mut has = false;
        tasks::act::<W>(|me| {
            has = lock.take(me);
            if !has {
                waits();
            }
            Calls::NOBODY
        });
        if has {
            return slept;
        }
        tasks::sleep::<W>();
    }
    unreachable!()
}

pub fn give_back<W: Sharing, const HANDED: u8>(lock: &Lock<W, HANDED>) {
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

    let lock = Lock::<W, HANDED>::NEW;
    let number = AtomicU64::new(0);
    let [begun, done] = [const { AtomicUsize::new(0) }; 2];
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
        // A CPU can come some ms later, and the first ones would be ready by then without having met anybody.
        begun.fetch_add(1, Relaxed);
        while begun.load(Relaxed) < adding {
            tasks::give_up::<W>();
        }
        for round in 1..=each {
            let mut in_list_at = None;
            if locks {
                let times = take_and::<W, HANDED>(&lock, || {
                    in_list_at.get_or_insert_with(|| number.load(Relaxed));
                });
                slept.fetch_add(times, Relaxed);
                most_slept.fetch_max(times, Relaxed);
            }
            let cuts = tasks::cuts_of(task);
            let old = number.load(Relaxed);
            // The others that had it since this one was in the list, for all ways of giving it back. Not since it
            // asked: it can lose the CPU between the two, and then nobody knows yet that it waits. Who gets it
            // without the list has let nobody pass.
            most_passed.fetch_max(old - in_list_at.unwrap_or(old), Relaxed);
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
    // How often a task sleeps for one turn at most. Not only an upper limit: otherwise a lock that is always
    // handed over would pass for each of the three. That it is more than 2 where anybody can take it is not
    // certain, but 14 is the least that was seen.
    let (how, fits) = match (locks, HANDED) {
        (false, _) => ("no_lock", most_slept == 0),
        (_, handed::ALWAYS) => ("handed_over", most_slept == 1),
        (_, handed::AFTER_ONE) => ("handed_over_after_one", most_slept == 2),
        _ => ("free_for_anybody", most_slept > 2),
    };
    // If it is always handed over, whoever has it and those that wait already come first, each once.
    let in_order = HANDED != handed::ALWAYS || most_passed < adding as u64;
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
    let lost_fits = if locks {
        lost == 0 && slept >= ENOUGH
    } else {
        lost >= ENOUGH
    };
    let was_cut_off = only_work == 0 || cut_off >= ENOUGH;
    tries.ends(ran.ended == tasks && lost_fits && fits && in_order && was_cut_off);
}

/// A count, and beside it how many were given and taken.
struct Counted {
    count: Count<Real, QueueLock, { cpu::MOST }>,
    given: AtomicU64,
    taken: AtomicU64,
    /// How often one was taken that nobody had given.
    too_many: AtomicU64,
}

impl Counted {
    fn new() -> Self {
        Self {
            count: Count::NEW,
            given: AtomicU64::new(0),
            taken: AtomicU64::new(0),
            too_many: AtomicU64::new(0),
        }
    }

    /// Says whether that needed a message.
    fn give(&self) -> bool {
        // Before the count itself has it. So nobody can take one that is not in this number.
        self.given.fetch_add(1, Relaxed);
        let mut needs_message = false;
        tasks::act::<OneWatched>(|me| {
            let calls = self.count.give(me);
            needs_message = !calls.is_empty();
            calls
        });
        needs_message
    }

    fn take(&self) {
        let mut has = false;
        while !has {
            tasks::act::<OneWatched>(|me| {
                has = self.count.take(me);
                Calls::NOBODY
            });
            if !has {
                tasks::sleep::<OneWatched>();
            }
        }
        let taken = self.taken.fetch_add(1, AcqRel) + 1;
        if taken > self.given.load(Relaxed) {
            self.too_many.fetch_add(1, Relaxed);
        }
    }

    /// For the line of the try, and whether it fits.
    fn ends(&self) -> bool {
        let [given, taken, too_many] =
            [&self.given, &self.taken, &self.too_many].map(|number| number.load(Relaxed));
        print!(" given={given} taken={taken} taken_before_given={too_many}");
        given == taken && too_many == 0
    }
}

/// Half of the tasks take what the other half and the timers give. So many are given as are taken.
fn counted(tries: &mut Tries, cpus: usize) {
    const BY_TIMERS: u64 = 400;
    const EACH: u64 = 100;
    const PAIRS: u64 = TASKS as u64 / 2;

    let counted = Counted::new();
    let by_timers = AtomicU64::new(0);
    let timer = || {
        if by_timers.fetch_add(1, Relaxed) < BY_TIMERS {
            counted.give();
        }
    };
    let ran = tasks::interrupted(20, &timer, || {
        tasks::on::<OneWatched>(cpus, TASKS, "counted", LIMIT_US, NO_END, &|task| {
            if task as u64 >= PAIRS {
                for _ in 0..EACH {
                    counted.give();
                    tasks::give_up::<OneWatched>();
                }
                return;
            }
            for _ in 0..EACH + BY_TIMERS / PAIRS {
                counted.take();
            }
        })
    });
    print!(
        "COUNTED way={} timers=true cpus={cpus} tasks={TASKS} ended={} halts={}",
        OneWatched::NAME,
        ran.ended,
        ran.halts
    );
    let fits = counted.ends();
    tries.ends(ran.ended == TASKS && fits);
}

/// One task gives one to each of the others, and waits for them without giving up its CPU. No timer comes, so a CPU
/// that is not called when something was given goes on halting, and that is seen.
fn counted_without_timers(tries: &mut Tries, cpus: usize) {
    const ROUNDS: u64 = 300;
    /// Until the others sleep and their CPUs have halted.
    const PAUSE_US: u64 = 100;

    let takers = cpus as u64 - 1;
    let counted = Counted::new();
    let [needed, lay, late] = [const { AtomicU64::new(0) }; 3];
    let ran = tasks::on::<OneWatched>(
        cpus,
        cpus,
        "counted_without_timers",
        LIMIT_US,
        NO_END,
        &|task| {
            for round in 1..=ROUNDS {
                let all_taken = || counted.taken.load(Acquire) >= round * takers;
                if task > 0 {
                    counted.take();
                    // It keeps its CPU until all have one. So a CPU that halts then has no task because one
                    // still sleeps, or lies in the queue.
                    while !all_taken() {
                        core::hint::spin_loop();
                    }
                    continue;
                }
                let begin = cpu::now();
                while round % 2 == 0 && cpu::now().saturating_sub(begin) < apic::from_us(PAUSE_US) {
                    core::hint::spin_loop();
                }
                for _ in 0..takers {
                    needed.fetch_add(u64::from(counted.give()), Relaxed);
                }
                let begin = cpu::now();
                let [mut is_late, mut has_called_all] = [false; 2];
                while !all_taken() {
                    if !has_called_all
                        && cpu::now().saturating_sub(begin) > apic::from_us(NO_ANSWER_US)
                    {
                        // As in `waker_goes_on`.
                        if (0..cpus).any(tasks::halts_uncalled) && !all_taken() {
                            has_called_all = true;
                            lay.fetch_add(1, Relaxed);
                            tasks::call_all_others();
                        } else if !is_late {
                            is_late = true;
                            late.fetch_add(1, Relaxed);
                        }
                    }
                    core::hint::spin_loop();
                }
            }
        },
    );
    let [needed, lay, late] = [needed, lay, late].map(AtomicU64::into_inner);
    print!(
        "COUNTED way={} timers=false cpus={cpus} tasks={cpus} ended={} halts={} rounds={ROUNDS} \
         needed_a_message={needed} lay_in_queue={lay} late={late}",
        OneWatched::NAME,
        ran.ended,
        ran.halts
    );
    let fits = counted.ends();
    tries.ends(ran.ended == cpus && fits && lay == 0 && needed >= ENOUGH);
}

/// One task has the lock, another one sleeps for it, and a third one looks in a loop until it gets it. Then it is
/// given back. If it is free then, the one that looks is there sooner than the one that has to wake up, but only if
/// it may take the lock although somebody is noted to wait. If not, or if the lock is handed over, it gets it only
/// after that one, however long that takes. `AFTER_ONE` hands over to one that waits for the second time, and this
/// one waits for the first time.
fn loops_beside_a_sleeper<const HANDED: u8>(tries: &mut Tries, if_free: bool) {
    const ROUNDS: u64 = 100;
    const HOLDS_US: u64 = 20;
    const TASKS: u64 = 3;

    let lock = Lock::<OneWatched, HANDED>::NEW;
    let [has_it, in_list, looks, number, first] = [const { AtomicU64::new(0) }; 5];
    let wait_for = |what: &AtomicU64, round: u64| {
        while what.load(Acquire) < round {
            core::hint::spin_loop();
        }
    };
    let ran = tasks::on::<OneWatched>(
        3,
        TASKS as usize,
        "loops_beside_a_sleeper",
        LIMIT_US,
        NO_END,
        &|task| {
            for round in 1..=ROUNDS {
                match task {
                    0 => {
                        take::<OneWatched, _>(&lock);
                        has_it.store(round, Release);
                        wait_for(&in_list, round);
                        wait_for(&looks, round);
                        let end = cpu::now() + apic::from_us(HOLDS_US);
                        while cpu::now() < end {
                            core::hint::spin_loop();
                        }
                    }
                    1 => {
                        wait_for(&in_list, round);
                        let mut has = false;
                        while !has {
                            tasks::act::<OneWatched>(|me| {
                                has = if if_free {
                                    lock.take_if_free(me)
                                } else {
                                    lock.try_take(me)
                                };
                                Calls::NOBODY
                            });
                            looks.store(round, Release);
                            core::hint::spin_loop();
                        }
                        // Only the first one has had it in this round.
                        let is_first = number.load(Relaxed) == TASKS * (round - 1) + 1;
                        first.fetch_add(u64::from(is_first), Relaxed);
                    }
                    _ => {
                        wait_for(&has_it, round);
                        take_and::<OneWatched, _>(&lock, || in_list.store(round, Release));
                    }
                }
                // In two steps, behind the lock.
                let old = number.load(Relaxed);
                number.store(old + 1, Release);
                give_back::<OneWatched, _>(&lock);
                wait_for(&number, TASKS * round);
            }
        },
    );
    let [number, first] = [number, first].map(AtomicU64::into_inner);
    print!(
        "LOOPS_BESIDE_A_SLEEPER how={} handed={} way={} ended={} rounds={ROUNDS} turns_with_it={number} \
         before_the_sleeper={first}",
        if if_free { "take_if_free" } else { "try_take" },
        match HANDED {
            handed::ALWAYS => "always",
            handed::AFTER_ONE => "after_one",
            _ => "never",
        },
        OneWatched::NAME,
        ran.ended
    );
    let fits = if if_free && HANDED != handed::ALWAYS {
        first > ROUNDS / 2
    } else {
        first == 0
    };
    tries.ends(ran.ended as u64 == TASKS && number == TASKS * ROUNDS && fits);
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
    let lock = Lock::<W, { handed::NEVER }>::NEW;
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
                    has = lock.take_if_free(me);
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
