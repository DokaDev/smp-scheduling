// SPDX-License-Identifier: GPL-2.0-or-later
//! The other ways to share the tasks, and to keep two CPUs off one stack. All of them make the same tries.
//! They are `Watched`, and what stops a CPU there could hide a mistake. So each makes `mixed` without that too,
//! but not with KVM.

use core::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

use smp_scheduling::way::{
    Both, EveningOut, Fixed, LockHeld, OneQueue, PassedOver, Queues, Taking, WaitedFor, Way, Woken,
};

use super::meeting::{Edge, Meeting};
use super::{LIMIT_US, Tries, interrupts, moves_fit, registers, turn_if_needed, wakeups};
use crate::tasks::{
    self, Begin, EveningOutBy, Loops, OneQueueAgain, Sharing, TASKS, TakingHalf, ToHalted, Watched,
};
use crate::{apic, cpu, wake};

/// The ways to keep two CPUs off one stack, with one queue.
pub fn with_one_queue(tries: &mut Tries) {
    // Has made the tries that are not new here already, in the run without a name.
    new_ones::<Watched<OneQueue>>(tries);
    old_ones::<Watched<PassedOver>>(tries);
    old_ones::<Watched<WaitedFor>>(tries);
    old_ones::<Watched<LockHeld>>(tries);
    unwatched::<PassedOver>(tries);
    unwatched::<WaitedFor>(tries);
    unwatched::<LockHeld>(tries);
    in_a_loop::<Watched<Loops<OneQueue>>>(tries);
    unwatched::<OneQueueAgain>(tries);
}

/// The ways with a queue for each CPU.
pub fn with_own_queues(tries: &mut Tries) {
    old_ones::<Watched<Fixed>>(tries);
    old_ones::<Watched<Taking>>(tries);
    old_ones::<Watched<TakingHalf>>(tries);
    old_ones::<Watched<ToHalted>>(tries);
    old_ones::<Watched<EveningOut>>(tries);
    old_ones::<Watched<Both>>(tries);
    for cpus in counts().filter(|cpus| *cpus > 1) {
        shares::<Watched<EveningOutBy<5, 0>>>(tries, cpus);
        shares::<Watched<EveningOutBy<4, 2>>>(tries, cpus);
    }
    in_a_loop::<Watched<Loops<Taking>>>(tries);
    unwatched::<Fixed>(tries);
    unwatched::<Taking>(tries);
    unwatched::<TakingHalf>(tries);
    unwatched::<ToHalted>(tries);
    unwatched::<EveningOut>(tries);
    unwatched::<Both>(tries);
}

fn counts() -> impl Iterator<Item = usize> {
    let there = wake::there();
    [1, 2, there - 1, there]
        .into_iter()
        .enumerate()
        .filter(move |(place, cpus)| {
            if *place < 2 {
                *cpus <= there
            } else {
                *cpus > 2
            }
        })
        .map(|(_, cpus)| cpus)
}

fn old_ones<W: Sharing>(tries: &mut Tries) {
    for cpus in counts() {
        registers::giving_up::<W>(tries, cpus, TASKS);
        // A task that is alone on its CPU is never cut off.
        let few = match W::Way::QUEUES {
            Queues::One => cpus + 1,
            Queues::Each => 2 * cpus,
        };
        for tasks in [few, TASKS] {
            registers::cut_off::<W>(tries, cpus, tasks);
        }
        wakeups::in_turns::<W>(tries, cpus, cpus, 50);
        interrupts::woken_by_interrupts::<W>(tries, cpus, TASKS);
        for tasks in [1, TASKS] {
            interrupts::until_a_time::<W>(tries, cpus, tasks);
        }
        // Where a CPU goes on with what it has, the timer calls no other one.
        if cpus > 1 && W::LOOKS_AGAIN {
            interrupts::timer_calls::<W>(tries, cpus);
        }
    }
    // Where the task that was woken goes to the queue of another CPU, its waker has nothing to take.
    let takes_it = matches!(
        (W::Way::QUEUES, W::Way::WOKEN),
        (Queues::One, _) | (_, Woken::WhereItIsWoken)
    );
    if wake::there() > 2 && takes_it {
        for ends in [false, true] {
            wakeups::gives_up::<W>(tries, ends);
        }
    }
    // Each round costs messages, and more CPUs do nothing else than these. With three the messages that
    // come out of `left` are needed too, but not in the ways that put the old task back before.
    for cpus in 2..=wake::there().min(3) {
        wakeups::waker_goes_on::<W>(tries, cpus, cpus - 1, false);
    }
    new_ones::<W>(tries);
}

fn new_ones<W: Sharing>(tries: &mut Tries) {
    for cpus in counts() {
        mixed::<W>(tries, cpus, cpus + 1);
        mixed::<W>(tries, cpus, TASKS);
        if cpus > 1 {
            ends::<W>(tries, cpus, false);
            ends::<W>(tries, cpus, true);
            alone::<W>(tries, cpus);
            all_on_one::<W>(tries, cpus);
            shares::<W>(tries, cpus);
        }
    }
}

/// A CPU without a task looks for one in a loop and does not halt.
fn in_a_loop<W: Sharing>(tries: &mut Tries) {
    for cpus in counts() {
        mixed::<W>(tries, cpus, cpus + 1);
        mixed::<W>(tries, cpus, TASKS);
        interrupts::until_a_time::<W>(tries, cpus, 1);
    }
}

/// Here nothing stops a CPU that goes to a stack which another one has not left. So without KVM only, and see
/// `Tries::may_run`.
fn unwatched<W: Sharing>(tries: &mut Tries) {
    if !cpu::is_emulated() {
        return;
    }
    for cpus in counts() {
        mixed::<W>(tries, cpus, cpus + 1);
        mixed::<W>(tries, cpus, TASKS);
    }
}

/// Every task loses the CPU by giving up, by the timer and by sleeping. Half of them sleep until a time,
/// the others wake each other in pairs.
fn mixed<W: Sharing>(tries: &mut Tries, cpus: usize, tasks: usize) {
    const ROUNDS: u64 = 60;
    const LOOPS: u64 = 20_000;

    if !tries.may_run::<W>() {
        return;
    }
    let wrong = AtomicU64::new(0);
    let before = apic::sent_count();
    let ran = tasks::on::<W>(cpus, tasks, "mixed", LIMIT_US, 50, &|task| {
        let other = task ^ 1;
        let in_pair = task % 4 < 2 && other < tasks;
        for round in 1..=ROUNDS {
            let changed = registers::over_switch::<W>(task, round).unwrap_or(0)
                + registers::over_loop(task, round, LOOPS);
            wrong.fetch_add(changed, Relaxed);
            if in_pair {
                tasks::wake::<W>(other);
                tasks::sleep::<W>();
            } else {
                let us = (task as u64 * 7 + round * 13) % 32 * 5;
                tasks::sleep_until::<W>(cpu::now() + apic::from_us(us));
            }
        }
    });
    let wrong = wrong.into_inner();
    let looks = || (0..cpus).map(tasks::looks_of);
    let messages = apic::sent_count() - before;
    // One that comes so late may have left all turns to the others.
    let late = looks().position(|(came_after, _)| 2 * came_after >= ran.turns);
    print!(
        "MIXED way={} watched={} cpus={cpus} tasks={tasks} ended={} turns={} moves={} cuts={} halts={} \
         messages={} wrong={wrong}",
        W::NAME,
        W::IS_WATCHED,
        ran.ended,
        ran.turns,
        ran.moves,
        ran.cuts,
        ran.halts,
        messages,
    );
    print!(" first_look_after_turns=");
    looks().for_each(|(came_after, _)| print!("{came_after},"));
    print!(" longest_without_a_look_us=");
    looks().for_each(|(_, unasked)| print!("{},", apic::to_us(unasked)));
    if let Some(cpu) = late {
        print!(" late_cpu={cpu}");
    }
    // Among two that were there in time tasks have to move.
    let in_time = looks().filter(|(came_after, _)| 2 * came_after < ran.turns);
    let nobody_to_share_with = in_time.count() < 2 && ran.moves == 0;
    let moves_fit = moves_fit::<W>(&ran, cpus, tasks) || nobody_to_share_with;
    // Nobody calls a CPU that does not halt, except once to begin and once at the end.
    let loops_fit = !W::LOOPS || ran.halts == 0 && messages <= 2 * (cpus as u64 - 1);
    tries.ends(ran.ended == tasks && moves_fit && loops_fit && wrong == 0);
}

/// A task waits for the end of another one and then starts a new one with its number, on the same stack.
/// Either it sleeps until then. Or it is steered to the moment at which the other one leaves its stack, and
/// finds the number in use if it comes before.
fn ends<W: Sharing>(tries: &mut Tries, cpus: usize, sleeps: bool) {
    const ROUNDS: u64 = 300;
    const SECOND: usize = 1;

    let meeting = Meeting::new();
    let [done, wrong, came_before] = [const { AtomicU64::new(0) }; 3];
    let turn_us = turn_if_needed::<W>();
    let ran = tasks::on::<W>(cpus, 2, "ends", LIMIT_US, turn_us, &|task| {
        if task == SECOND {
            let round = done.load(Acquire) + 1;
            if !sleeps {
                meeting.follows(round);
            }
            done.store(round, Release);
            return;
        }
        let mut edge = Edge::new();
        for round in 1..=ROUNDS {
            let was_before = if sleeps {
                tasks::claim_at_the_end::<W>(SECOND) > 0
            } else {
                meeting.leads(round, edge.near(round));
                let is_free = tasks::claim::<W>(SECOND);
                while !is_free && !tasks::claim::<W>(SECOND) {
                    core::hint::spin_loop();
                }
                !is_free
            };
            edge.came(!was_before);
            came_before.fetch_add(u64::from(was_before), Relaxed);
            wrong.fetch_add(u64::from(done.load(Acquire) != round), Relaxed);
            if round < ROUNDS {
                tasks::start_claimed::<W>(SECOND, 1);
            } else {
                tasks::act::<W>(|me| me.give_back(SECOND));
            }
        }
    });
    let [came_before, wrong] = [came_before, wrong].map(AtomicU64::into_inner);
    print!(
        "ENDS way={} sleeps={sleeps} cpus={cpus} ended={} turns={} moves={} rounds={ROUNDS} \
         came_before={came_before} wrong={wrong}",
        W::NAME,
        ran.ended,
        ran.turns,
        ran.moves,
    );
    let both_sides = (ROUNDS / 10..ROUNDS - ROUNDS / 10).contains(&came_before);
    let meets = if sleeps { came_before > 0 } else { both_sides };
    // Each task that had the second number had a turn, and the first one.
    tries.ends(ran.ended == 2 && meets && wrong == 0 && ran.turns > ROUNDS);
}

/// One task, and all other CPUs have nothing to do.
fn alone<W: Sharing>(tries: &mut Tries, cpus: usize) {
    const SLEEPS: u64 = 50;

    let before = apic::sent_count();
    let timers = [0, 1, 2, 3, 4, 5, 6, 7].map(apic::timers_of);
    let ran = tasks::on::<W>(cpus, 1, "alone", LIMIT_US, 50, &|task| {
        // At the start each CPU looks once, and may get the task if it comes before the first one.
        while tasks::halt_count() < cpus as u64 - 1 {
            core::hint::spin_loop();
        }
        for round in 0..SLEEPS {
            tasks::give_up::<W>();
            registers::over_loop(task, round, 20_000);
            tasks::sleep_until::<W>(cpu::now() + apic::from_us(round * 5));
        }
    });
    let messages = apic::sent_count() - before;
    // Most of all that did not have the task.
    let its_cpu = tasks::cpu_of(0);
    let others = (0..cpus).filter(|cpu| *cpu != its_cpu);
    let most_timers = others
        .map(|cpu| apic::timers_of(cpu) - timers[cpu])
        .max()
        .unwrap_or(0);
    print!(
        "ALONE way={} cpus={cpus} ended={} turns={} moves={} messages={messages} \
         timers_of_another_cpu={most_timers}",
        W::NAME,
        ran.ended,
        ran.turns,
        ran.moves,
    );
    // Without taking, a CPU that has halted compares the queues from time to time. It sees how many lie in
    // the other one, and not whether anything runs there: one that is about to take its only task looks
    // like one that has two.
    let may_move = W::Way::EVENS.is_some() && W::Way::TAKES.is_none();
    // At most one for each wakeup, and two for each other CPU: to begin, and at the end.
    let few_messages = messages <= SLEEPS + 2 * (cpus as u64 - 1);
    // One that has halted without a time to compare the queues has nothing to set its timer to. With a timer
    // it would look again at each turn, and a message that is missing would not be noticed.
    let few_timers = most_timers <= 1 || W::Way::EVENS.is_some();
    tries.ends(ran.ended == 1 && (ran.moves == 0 || may_move) && few_messages && few_timers);
}

/// All tasks begin on the first CPU. They go on until each CPU has had one, if the way shares them, but only
/// for as long as a CPU may halt beside a ready task: the machine underneath may take a CPU away for longer
/// than the tasks need. With KVM one got its first task after 35 ms.
///
/// This shows that the tasks get from one queue to all CPUs, and it is the only try that notices a CPU that
/// never takes one from another. It does not show that a CPU that has halted is called: all tasks are ready
/// before the CPUs come, so each of them finds one when it looks for the first time. `in_turns`,
/// `waker_goes_on` and the steps show that.
fn all_on_one<W: Sharing>(tries: &mut Tries, cpus: usize) {
    const TURN_US: u64 = 200;
    /// Of each task, at least.
    const TURNS: u64 = 40;

    let tasks = 2 * cpus;
    // When each CPU ran a task for the first time.
    let first = [const { AtomicU64::new(u64::MAX) }; cpu::MOST];
    let begin = Begin {
        cpus,
        tasks,
        on: &|_| 0,
    };
    let shares = W::LOOKS_AGAIN || W::Way::EVENS.is_some();
    let some_wait = || {
        shares
            && first[..cpus]
                .iter()
                .any(|time| time.load(Relaxed) == u64::MAX)
    };
    let end = cpu::now() + apic::from_us(super::STAYS_US);
    apic::latest_timer();
    let ran = begin.run::<W>("all_on_one", LIMIT_US, TURN_US, &|task| {
        while tasks::ran_of(task) < apic::from_us(TURN_US * TURNS)
            || some_wait() && cpu::now() < end
        {
            first[cpu::this().number()].fetch_min(cpu::now(), Relaxed);
            registers::over_loop(task, 1, 1000);
        }
    });
    let first = first.map(AtomicU64::into_inner);
    let had_work = first.iter().filter(|time| **time != u64::MAX).count();
    let times = || first.iter().filter(|time| **time != u64::MAX);
    let latest = times().max().unwrap_or(&0) - times().min().unwrap_or(&0);
    // If a CPU was late: whether it was so when it looked for the first time, and whether a timer was.
    let came = || (0..cpus).map(tasks::came);
    let came_apart = came().max().unwrap_or(0) - came().min().unwrap_or(0);
    print!(
        "ALL_ON_ONE way={} cpus={cpus} tasks={tasks} ended={} had_work={had_work} latest_us={} \
         began_apart_us={} timer_late_us={} turn_us={TURN_US} moves={}",
        W::NAME,
        ran.ended,
        apic::to_us(latest),
        apic::to_us(came_apart),
        apic::to_us(apic::latest_timer()),
        ran.moves
    );
    tries.ends(ran.ended == tasks && had_work == if shares { cpus } else { 1 });
}

/// One task more than CPUs, and none gives up. How equally the time is spread is only printed: on a computer
/// that others use too it says as much about them. But each task has to get some, and no CPU that has had
/// one may halt before the end, as there is always a task for it. Evening out alone does not promise that:
/// who compares at the start can take the only task of a CPU that has not begun yet, and that one may halt
/// until it compares. Without KVM one halted in 101 of 200 tries, in the first 5 of 50 ms.
fn shares<W: Sharing>(tries: &mut Tries, cpus: usize) {
    const TURN_US: u64 = 500;
    const TURNS: u64 = 100;
    /// So many times as long at most, if it has not compared often enough by then. With 7 CPUs on 3 real ones
    /// 4 moves were the least that was seen.
    const LONGER: u64 = 10;

    let tasks = cpus + 1;
    // By taking alone one task moves at most once. A way that takes and compares has to do both, and the second
    // move is one by comparing.
    let does_both = W::Way::EVENS.is_some() && W::Way::TAKES.is_some();
    let begun = AtomicUsize::new(0);
    let end = AtomicU64::new(u64::MAX);
    let is_over = AtomicBool::new(false);
    let [halts, latest_turn] = [const { AtomicU64::new(0) }; 2];
    let ran = tasks::on::<W>(cpus, tasks, "shares", LIMIT_US, TURN_US, &|_| {
        if begun.fetch_add(1, Relaxed) == 0 {
            end.store(cpu::now() + apic::from_us(TURN_US * TURNS), Relaxed);
        }
        loop {
            // In this order. CPUs do halt when tasks have ended, and the clock of this one may be behind.
            // But each task has seen or written this word before it ends, so whoever sees such a halt sees
            // that too.
            let so_far = tasks::halts_after_work();
            if is_over.load(Acquire) {
                return;
            }
            let over_for = cpu::now().saturating_sub(end.load(Relaxed));
            let too_few = || does_both && tasks::moves_so_far(tasks) < 2;
            let goes_on = over_for < (LONGER - 1) * apic::from_us(TURN_US * TURNS) && too_few();
            if over_for > 0 && !goes_on {
                is_over.store(true, Release);
                return;
            }
            halts.fetch_max(so_far, Relaxed);
            latest_turn.fetch_max(tasks::turn_was_late().unwrap_or(0), Relaxed);
        }
    });
    let [halts, latest_turn] = [halts, latest_turn].map(AtomicU64::into_inner);
    let of = || (0..tasks).map(|task| apic::to_us(tasks::ran_of(task)));
    let [least, most] = [of().min(), of().max()].map(|us| us.unwrap_or(0));
    print!(
        "SHARES way={} cpus={cpus} tasks={tasks} ended={} least_us={least} most_us={most} \
         turn_us={TURN_US} went_on={} moves={} halts_before_the_end={halts} turns={} began_together={} \
         latest_turn_us={}",
        W::NAME,
        ran.ended,
        ran.went_on,
        ran.moves,
        ran.turns,
        ran.together,
        apic::to_us(latest_turn),
    );
    let may_halt = W::Way::EVENS.is_some() && W::Way::TAKES.is_none();
    let moves_enough = !does_both || ran.moves > 1;
    // The smallest part that was seen is 0.108, with 8 CPUs on 3 real ones.
    let fair = least >= most / 20 && least > 0;
    tries.ends(ran.ended == tasks && fair && moves_enough && (halts == 0 || may_halt));
}
