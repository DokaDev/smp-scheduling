// SPDX-License-Identifier: GPL-2.0-or-later
//! Interrupts that wake tasks, whatever the CPU does when they are due, and tasks that sleep until a time.

use core::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

use smp_scheduling::way::OneQueue;

use super::meeting::{ENOUGH, Edge, MOST_ROUNDS, NO_ANSWER_US, work};
use super::{LIMIT_US, Tries, counts, turn_if_needed};
use crate::cpu::InterruptsOff;
use crate::tasks::{self, Begin, HaltsTooLate, NO_END, Sharing, TASKS, Watched};
use crate::{apic, cpu, wake};

/// Of some sleeps of `LONG_US` and more the one that is the least late is not later than this. Of 766 tries in
/// right kernels it was 180 us in one and 118 at most in the others. A timer that takes twice the time is late
/// by as much as they are long.
const MOST_LATE_US: u64 = 1000;
const LONG_US: u64 = 2000;

pub fn all(tries: &mut Tries) {
    for cpus in counts() {
        for tasks in [2, cpus + 2, TASKS]
            .into_iter()
            .skip(usize::from(cpus == 1))
        {
            woken_by_interrupts::<Watched<OneQueue>>(tries, cpus, tasks);
        }
        for tasks in [1, TASKS] {
            until_a_time::<Watched<OneQueue>>(tries, cpus, tasks);
        }
        if cpus > 1 {
            timer_calls::<Watched<OneQueue>>(tries, cpus);
        }
    }
    if wake::there() > 1 {
        messages_without_work::<Watched<OneQueue>>(tries, wake::there());
    }
    before_the_halt::<OneQueue>(tries, "with_the_halt", false);
    before_the_halt::<HaltsTooLate>(tries, "before_the_halt", true);
}

/// One half of the tasks sleeps, the other half gives up all the time, so that a CPU is often between two
/// tasks when its timer is due. The handler wakes the sleeping ones in turn. A wakeup that is lost leaves
/// a task asleep for good, and one too many ends a sleep for which none was given. With more tasks than
/// CPUs that is done again until the timer was due between two tasks often enough.
pub fn woken_by_interrupts<W: Sharing>(tries: &mut Tries, cpus: usize, tasks: usize) {
    const WAKEUPS: usize = 800;
    const OFTEN_ENOUGH: u64 = 10;
    const MOST_BLOCKS: u64 = 50;

    // With KVM the handler takes 20 us in the middle, and the tasks need some time in between.
    let every_us = if cpu::is_emulated() { 20 } else { 40 };
    let sleepers = tasks / 2;
    let sleeps = WAKEUPS / sleepers;
    let given = AtomicUsize::new(0);
    let awake = AtomicUsize::new(0);
    let wrong = AtomicU64::new(0);
    let before = apic::sent_count();
    let wakes = || {
        let number = given.fetch_add(1, Relaxed);
        if number < sleeps * sleepers {
            tasks::wake::<W>(number % sleepers);
        }
    };
    let work = |task| {
        if task >= sleepers {
            while awake.load(Relaxed) < sleepers {
                tasks::give_up::<W>();
            }
            return;
        }
        for sleep in 0..sleeps {
            tasks::sleep::<W>();
            // The number of its wakeup was given before.
            let too_early = given.load(Relaxed) <= sleep * sleepers + task;
            wrong.fetch_add(u64::from(too_early), Relaxed);
        }
        awake.fetch_add(1, Relaxed);
    };
    let mut all_ended = true;
    let [mut blocks, mut between, mut turns, mut moves, mut halts] = [0; 5];
    while blocks == 0 || tasks > cpus && between < OFTEN_ENOUGH && blocks < MOST_BLOCKS {
        given.store(0, Relaxed);
        awake.store(0, Relaxed);
        let ran = tasks::interrupted(every_us, &wakes, || {
            let turn_us = turn_if_needed::<W>();
            tasks::on::<W>(cpus, tasks, "interrupts", LIMIT_US, turn_us, &work)
        });
        all_ended &= ran.ended == tasks;
        blocks += 1;
        between += ran.between;
        turns += ran.turns;
        moves += ran.moves;
        halts += ran.halts;
    }
    let wrong = wrong.into_inner();
    print!(
        "WOKEN_BY_INTERRUPTS way={} cpus={cpus} tasks={tasks} all_ended={all_ended} blocks={blocks} \
         wakeups={} due_between_two_tasks={between} turns={turns} moves={moves} halts={halts} \
         messages={} wrong={wrong}",
        W::NAME,
        blocks * (sleeps * sleepers) as u64,
        apic::sent_count() - before,
    );
    let often_enough = between >= OFTEN_ENOUGH || tasks <= cpus;
    tries.ends(all_ended && often_enough && wrong == 0);
}

/// A message that nothing is asked with, as in the measurements. It ends the halt of a CPU that has no work, and
/// that one halts again.
fn messages_without_work<W: Sharing>(tries: &mut Tries, cpus: usize) {
    /// To each other CPU.
    const ROUNDS: u64 = 10;
    /// Every second one comes when the CPU has halted for a while, the others as soon as it says that it does.
    const HALTED_FOR_US: u64 = 20;

    let [came, ended_a_halt, later_by_its_clock] = [const { AtomicU64::new(0) }; 3];
    let ran = tasks::on::<W>(cpus, 1, "messages_without_work", LIMIT_US, NO_END, &|_| {
        // It never sleeps and its turn has no end, so it stays here.
        let own = cpu::this().number();
        for other in (0..cpus).filter(|other| *other != own) {
            let halts_since = || {
                loop {
                    if let Some(began) = tasks::halts_since(other) {
                        return began;
                    }
                    core::hint::spin_loop();
                }
            };
            let before = apic::messages_came(other);
            let mut began = halts_since();
            for round in 1..=ROUNDS {
                let end = cpu::now() + round % 2 * apic::from_us(HALTED_FOR_US);
                while cpu::now() < end {
                    core::hint::spin_loop();
                }
                {
                    let _off = InterruptsOff::new();
                    apic::send_message(other);
                }
                while apic::messages_came(other) < before + round {
                    core::hint::spin_loop();
                }
                // The end of the halt was noted before the message was counted, so this is another halt.
                let next = halts_since();
                ended_a_halt.fetch_add(u64::from(next != began), Relaxed);
                let is_later = next > apic::message_came_at(other);
                later_by_its_clock.fetch_add(u64::from(is_later), Relaxed);
                began = next;
            }
            came.fetch_add(apic::messages_came(other) - before, Relaxed);
        }
    });
    let [came, ended_a_halt, later_by_its_clock] =
        [came, ended_a_halt, later_by_its_clock].map(AtomicU64::into_inner);
    let sent = ROUNDS * (cpus as u64 - 1);
    print!(
        "MESSAGES_WITHOUT_WORK way={} cpus={cpus} ended={} sent={sent} came={came} ended_a_halt={ended_a_halt} \
         halted_again_later_by_its_clock={later_by_its_clock} halts={}",
        W::NAME,
        ran.ended,
        ran.halts
    );
    tries.ends(ran.ended == 1 && came == sent && ended_a_halt == sent);
}

/// How late the latest was says something about the machine underneath, and is only printed. But that one
/// does not make all of them late. Too early is only what the same clock says that gave the time. With KVM it
/// can have been ahead of the others, and a task that wakes on another CPU finds an earlier time there.
/// There is no limit for that, see `clocks`.
pub fn until_a_time<W: Sharing>(tries: &mut Tries, cpus: usize, tasks: usize) {
    const SLEEPS: u64 = 20;

    let [too_early, by_another_clock, earliest, latest] = [const { AtomicU64::new(0) }; 4];
    let [least, least_long] = [const { AtomicU64::new(u64::MAX) }; 2];
    let [asked, elapsed, halted, there] = [const { AtomicU64::new(0) }; 4];
    let turn_us = turn_if_needed::<W>();
    // With more tasks the timer of one that had to wake sooner finds the others too. So only one that is alone
    // can say something about the timer, and it needs long sleeps for that.
    let step_us = if tasks == 1 { 100 } else { 10 };
    let ran = tasks::on::<W>(cpus, tasks, "until_a_time", LIMIT_US, turn_us, &|task| {
        let begin = cpu::now();
        for sleep in 0..SLEEPS {
            // Another order than that of the numbers, and now and then a time that has passed.
            let us = (task as u64 * 7 + sleep * 13) % 32 * step_us;
            let (now, gave_it) = cpu::now_and_here();
            let time = now + apic::from_us(us);
            asked.fetch_add(time - now, Relaxed);
            tasks::sleep_until::<W>(time);
            let (now, here) = cpu::now_and_here();
            if now < time && here != gave_it {
                by_another_clock.fetch_add(1, Relaxed);
                earliest.fetch_max(time - now, Relaxed);
                // By this clock nobody knows how late it was.
                continue;
            }
            too_early.fetch_add(u64::from(now < time), Relaxed);
            let late = now.saturating_sub(time);
            latest.fetch_max(late, Relaxed);
            // One whose time had passed already has not waited for the timer.
            if us > 0 {
                least.fetch_min(late, Relaxed);
            }
            if us >= LONG_US {
                least_long.fetch_min(late, Relaxed);
            }
        }
        // For one that is alone: the others still halt.
        let now = cpu::now();
        elapsed.store(now - begin, Relaxed);
        halted.store((0..cpus).map(tasks::halted).sum(), Relaxed);
        // Once more: `halted` has looked at the clock too, and this CPU can have been away before that.
        let now = cpu::now();
        let came = (0..cpus).map(|cpu| now.saturating_sub(tasks::came(cpu)));
        there.store(came.sum(), Relaxed);
    });
    let [too_early, by_another_clock, earliest, latest] =
        [too_early, by_another_clock, earliest, latest].map(AtomicU64::into_inner);
    let [least, least_long] = [least, least_long].map(AtomicU64::into_inner);
    // Without a long one there is nothing to print.
    let least_long = if tasks == 1 { least_long } else { 0 };
    print!(
        "SLEEPS_UNTIL way={} cpus={cpus} tasks={tasks} ended={} sleeps={} moves={} halts={} \
         least_late_us={} least_late_of_long_us={} latest_us={} too_early={too_early} early_by_another_clock={by_another_clock} by_us={}",
        W::NAME,
        ran.ended,
        SLEEPS * tasks as u64,
        ran.moves,
        ran.halts,
        apic::to_us(least),
        apic::to_us(least_long),
        apic::to_us(latest),
        apic::to_us(earliest),
    );
    let [asked, elapsed, halted, there] =
        [asked, elapsed, halted, there].map(AtomicU64::into_inner);
    let mut halted_fits = true;
    if tasks == 1 {
        // Its CPU halts while it sleeps, and all others all the time.
        let expected = (cpus as u64 - 1) * elapsed + asked;
        halted_fits = if W::LOOPS {
            halted == 0
        } else {
            (expected / 2..there + apic::from_us(1000)).contains(&halted)
        };
        print!(
            " asked_us={} elapsed_us={} all_halted_us={}",
            apic::to_us(asked),
            apic::to_us(elapsed),
            apic::to_us(halted),
        );
    }
    // Without KVM all CPUs have the same clock. With it one can be ahead of another by some us.
    let same_clock = by_another_clock == 0 || !cpu::is_emulated();
    let is_in_time = tasks > 1 || least_long < apic::from_us(MOST_LATE_US);
    let times_fit = too_early == 0 && same_clock && is_in_time && halted_fits;
    tries.ends(ran.ended == tasks && times_fit);
}

/// A task sleeps until a time, its CPU goes on with one that does not end, and all others halt. Then the timer
/// makes the first one ready, and only the message that comes out of that lets another CPU take it while the
/// second one still runs. If it does not come and none of the others was called, the wakeup lay in the queue.
/// With turns that end its own CPU would take it soon, and nothing would be seen.
pub fn timer_calls<W: Sharing>(tries: &mut Tries, cpus: usize) {
    const LEAST_ROUNDS: u64 = 20;
    /// So often all others have to have halted before the time comes, otherwise nothing was tried. On few CPUs
    /// that was so in 6 rounds of 20 only.
    const HALTED: u64 = 10;
    const MOST_ROUNDS: u64 = 200;
    /// The others have to halt before it is over.
    const SLEEPS_US: u64 = 1000;
    const SLEEPS: usize = 0;

    // It is the last one: every other CPU has one that holds it until this one runs.
    let goes_on = cpus;
    let [halted_before, lost, late, latest] = [const { AtomicU64::new(0) }; 4];
    let least = AtomicU64::new(u64::MAX);
    let mut all_ended = true;
    let mut rounds = 0;
    while rounds < LEAST_ROUNDS || halted_before.load(Relaxed) < HALTED && rounds < MOST_ROUNDS {
        rounds += 1;
        let time = AtomicU64::new(0);
        let holding = AtomicUsize::new(0);
        let [runs, is_back] = [const { AtomicBool::new(false) }; 2];
        let begin = Begin {
            cpus,
            tasks: cpus + 1,
            on: &|task| task % cpus,
        };
        let ran = begin.run::<W>("timer_calls", LIMIT_US, NO_END, &|task| {
            if task == SLEEPS {
                while holding.load(Acquire) < cpus - 1 {
                    core::hint::spin_loop();
                }
                let until = cpu::now() + apic::from_us(SLEEPS_US);
                time.store(until, Relaxed);
                tasks::sleep_until::<W>(until);
                is_back.store(true, Release);
                (1..cpus).for_each(tasks::wake::<W>);
                return;
            }
            if task != goes_on {
                holding.fetch_add(1, Release);
                while !runs.load(Acquire) {
                    core::hint::spin_loop();
                }
                tasks::sleep::<W>();
                return;
            }
            // The time was given on this CPU, if it is the one that the first task has left.
            let time = time.load(Relaxed);
            let own = cpu::this().number();
            let others = || (0..cpus).filter(|cpu| *cpu != own);
            runs.store(true, Release);
            let [mut have_halted, mut is_late] = [false; 2];
            while !is_back.load(Acquire) {
                let now = cpu::now();
                have_halted |= now < time && others().all(tasks::halts);
                // From when its own timer came, which has to send the message. Before that nothing is lost,
                // however late it is.
                let came = apic::timer_came_at(own);
                if came >= time && now > came + apic::from_us(NO_ANSWER_US) {
                    // Each of them, as only one is called. And still no answer: they halt again after it, and
                    // this CPU can have been away since it looked for that.
                    if others().all(tasks::halts_uncalled) && !is_back.load(Acquire) {
                        lost.fetch_add(1, Relaxed);
                        break;
                    }
                    is_late = true;
                }
                core::hint::spin_loop();
            }
            let late_by = cpu::now().saturating_sub(time);
            latest.fetch_max(late_by, Relaxed);
            least.fetch_min(late_by, Relaxed);
            late.fetch_add(u64::from(is_late), Relaxed);
            halted_before.fetch_add(u64::from(have_halted), Relaxed);
        });
        all_ended &= ran.ended == cpus + 1;
    }
    let [halted_before, lost, late, latest, least] =
        [halted_before, lost, late, latest, least].map(AtomicU64::into_inner);
    print!(
        "TIMER_CALLS way={} cpus={cpus} rounds={rounds} all_ended={all_ended} \
         others_halted_before={halted_before} lay_in_queue={lost} late={late} least_late_us={} latest_us={}",
        W::NAME,
        apic::to_us(least),
        apic::to_us(latest),
    );
    let is_in_time = least < apic::from_us(MOST_LATE_US);
    tries.ends(all_ended && halted_before >= HALTED && lost == 0 && is_in_time);
}

/// One CPU and one task, which sleeps. The interrupt that wakes it is steered to where the CPU has left the
/// task and has not halted yet. It has to end the halt. If it came before and the CPU halts nevertheless,
/// the task lies in the queue until the next interrupt, which is far away. That another one came long after
/// it tells this from a CPU that the machine underneath took away. Any other one, as the timer may come a
/// little early and is only set again then, but the halt has ended: with a rate that was measured 0.9 % too
/// high it was 2 ms early each time, and the wrong order did not end, as no wakeup seemed to lie.
fn before_the_halt<W: Sharing>(tries: &mut Tries, interrupts_on: &str, lies_expected: bool) {
    /// From setting the timer to the interrupt. With 20 and KVM nearly every interrupt found the task still
    /// running, even if it slept at once.
    const AHEAD_US: u64 = 100;
    /// The one that was the least late, 25 us at most in right kernels. With a timer that takes twice the
    /// time it would be as late as it was set ahead.
    const MOST_LATE_US: u64 = 60;
    const ENDS_AFTER_US: u64 = LIMIT_US / 2;

    let woken_at = AtomicU64::new(0);
    let asleep = AtomicBool::new(false);
    let found_running = AtomicBool::new(false);
    let [rounds, ran, lay, late] = [const { AtomicU64::new(0) }; 4];
    let [due, too_late, latest] = [const { AtomicU64::new(0) }; 3];
    let least = AtomicU64::new(u64::MAX);
    let wakes = || {
        if asleep.swap(false, Relaxed) {
            let now = cpu::now();
            woken_at.store(now, Relaxed);
            let after = now.saturating_sub(due.load(Relaxed));
            too_late.fetch_add(after, Relaxed);
            latest.fetch_max(after, Relaxed);
            least.fetch_min(after, Relaxed);
            found_running.store(cpu::this().tasks.running() == 0, Relaxed);
            tasks::wake::<W>(0);
        }
    };
    tasks::interrupted(4 * NO_ANSWER_US, &wakes, || {
        tasks::on::<W>(1, 1, "before_the_halt", LIMIT_US, NO_END, &|_| {
            let mut edge = Edge::new();
            let end = cpu::now() + apic::from_us(ENDS_AFTER_US);
            for round in 1..=MOST_ROUNDS {
                asleep.store(true, Relaxed);
                let begin = cpu::now();
                let time = begin + apic::from_us(AHEAD_US);
                due.store(time, Relaxed);
                tasks::interrupt_at(time);
                work(edge.near(round));
                tasks::sleep::<W>();
                let latest_interrupt = cpu::this().timer_came.load(Relaxed);
                let waited = latest_interrupt.saturating_sub(woken_at.load(Relaxed));
                if waited > apic::from_us(NO_ANSWER_US) {
                    lay.fetch_add(1, Relaxed);
                } else if cpu::now().saturating_sub(begin) > apic::from_us(NO_ANSWER_US) {
                    late.fetch_add(1, Relaxed);
                }
                rounds.fetch_add(1, Relaxed);
                let was_running = found_running.load(Relaxed);
                ran.fetch_add(u64::from(was_running), Relaxed);
                if lay.load(Relaxed) == ENOUGH {
                    return;
                }
                edge.came(was_running);
                assert!(
                    cpu::now() < end,
                    "{interrupts_on}: round={round} task_still_ran={} lay={} late={} near={} \
                     interrupts_late_by_us={} latest_us={}",
                    ran.load(Relaxed),
                    lay.load(Relaxed),
                    late.load(Relaxed),
                    edge.near(round + 1),
                    apic::to_us(too_late.load(Relaxed)) / round,
                    apic::to_us(latest.load(Relaxed)),
                );
            }
        })
    });
    let [rounds, ran, lay, late] = [rounds, ran, lay, late].map(AtomicU64::into_inner);
    let [too_late, latest, least] =
        [too_late, latest, least].map(|time| apic::to_us(time.into_inner()));
    print!(
        "BEFORE_THE_HALT interrupts_on={interrupts_on} rounds={rounds} task_still_ran={ran} \
         lay_in_queue={lay} late={late} interrupts_late_by_us={} least_us={least} latest_us={latest}",
        too_late / rounds
    );
    let both_sides = (rounds / 10..rounds - rounds / 10).contains(&ran);
    let as_expected = if lies_expected {
        lay >= ENOUGH
    } else {
        lay == 0 && both_sides
    };
    tries.ends(as_expected && least < MOST_LATE_US);
}
