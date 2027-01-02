// SPDX-License-Identifier: GPL-2.0-or-later
//! A CPU is stopped at every place of a stretch of code, one after the other, and another CPU does all of
//! its part meanwhile. With the trap flag the CPU raises a debug exception after each instruction. At the
//! chosen place the handler of that exception lets the other CPU begin, and waits until it is done.
//!
//! The flag belongs to the CPU, not to the task: a switch by a call does not exchange it. So the stretch
//! goes on behind a switch, on the stack of whatever runs there, up to the halt.
//!
//! Turns have no end here, so no CPU compares the queues: `evening_out` is the same as `fixed`.

use core::arch::asm;
use core::fmt::Arguments;
use core::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use smp_scheduling::sleeping::handed;
use smp_scheduling::way::{
    EveningOut, Fixed, LockHeld, NotesTooLate, NothingWaitsForLeft, OneQueue, PassedOver, Queues,
    Saved, Taking, WaitedFor, Way, Woken,
};

use super::meeting::ENOUGH;
use super::sleeping::{Lock, give_back, take};
use super::wakeups::{List, Waits};
use super::{LIMIT_US, Tries};
use crate::exceptions::{Interrupted, handle_debug};
use crate::tasks::{self, HaltsTooLate, NO_END, Sharing, TakingHalf, ToHalted, Watched};
use crate::{apic, cpu, wake};

const TRAP: u64 = 1 << 8;

pub fn all(tries: &mut Tries) {
    if wake::there() < 2 {
        return;
    }
    handle_debug(Some(after_instruction));
    sleeps::<OneQueue>(tries, false);
    sleeps::<NotesTooLate>(tries, true);
    sleeps::<HaltsTooLate>(tries, true);
    for how in [Waits::LooksFirst, Waits::NotesFirst, Waits::BehindLock] {
        looks_and_notes(tries, how);
    }
    wakes(tries);
    if wake::there() > 2 {
        two_wake(tries);
    }
    loses_its_stack::<Watched<OneQueue>>(tries, false);
    own_timer::<Watched<OneQueue>>(tries);
    if cpu::is_emulated() {
        loses_its_stack::<Watched<NothingWaitsForLeft>>(tries, true);
    }
    handle_debug(None);
}

/// The same for the other ways to keep two CPUs off one stack.
pub fn with_one_queue(tries: &mut Tries) {
    if wake::there() < 2 {
        return;
    }
    handle_debug(Some(after_instruction));
    of_way::<Watched<PassedOver>>(tries);
    of_way::<Watched<WaitedFor>>(tries);
    of_way::<Watched<LockHeld>>(tries);
    own_timer::<Watched<PassedOver>>(tries);
    own_timer::<Watched<WaitedFor>>(tries);
    own_timer::<Watched<LockHeld>>(tries);
    handle_debug(None);
}

/// The same while a task waits for a lock, gives one back, or waits for the end of another task.
pub fn with_locks(tries: &mut Tries) {
    if wake::there() < 2 {
        return;
    }
    handle_debug(Some(after_instruction));
    takes_a_lock(tries);
    gives_a_lock_back(tries);
    waits_for_the_end(tries);
    handle_debug(None);
}

/// The same with a queue for each CPU.
pub fn with_own_queues(tries: &mut Tries) {
    if wake::there() < 2 {
        return;
    }
    handle_debug(Some(after_instruction));
    of_way::<Watched<Taking>>(tries);
    of_way::<Watched<TakingHalf>>(tries);
    of_way::<Watched<ToHalted>>(tries);
    // Here no other CPU gets the task.
    sleeps::<Watched<Fixed>>(tries, false);
    sleeps::<Watched<EveningOut>>(tries, false);
    handle_debug(None);
}

fn of_way<W: Sharing>(tries: &mut Tries) {
    sleeps::<W>(tries, false);
    loses_its_stack::<W>(tries, false);
}

/// What the tasks do for the place with this number.
#[derive(Clone, Copy)]
struct Parts<'a> {
    /// The first one, before the stretch.
    before: &'a (dyn Fn() + Sync),
    /// The first one, one instruction after the other.
    stretch: &'a (dyn Fn(u64) + Sync),
    /// The first one afterwards.
    behind_it: &'a (dyn Fn(u64) + Sync),
    /// The second one, before the first one begins with `before`.
    before_other: &'a (dyn Fn() + Sync),
    /// The second one, when the first one has been stopped.
    other: &'a (dyn Fn(u64) + Sync),
    /// Whether the second one sleeps in there. It is as far as it can get when its CPU has halted.
    other_halts: bool,
    /// Whether the way makes it wait at most places until the first one has left its stack.
    other_waits: bool,
    /// The first one is not stopped. Its timer comes, and takes the CPU from it.
    own_timer: bool,
    /// Helps the one that does not come back.
    rescue: &'a (dyn Fn() + Sync),
    /// A third one, if there is one, again and again, and what lets it see the end.
    third: &'a (dyn Fn() + Sync),
    /// The third one does that once and ends. The first one starts it again.
    third_ends: bool,
    at_end: &'a (dyn Fn() + Sync),
    /// The first place, and how many further the next one is.
    first: u64,
    every: u64,
}

impl Parts<'_> {
    const NONE: Self = Parts {
        before: &|| {},
        stretch: &|_| {},
        behind_it: &|_| {},
        before_other: &|| {},
        other: &|_| {},
        other_halts: false,
        other_waits: false,
        own_timer: false,
        rescue: &tasks::call_all_others,
        third: &|| {},
        third_ends: false,
        at_end: &|| {},
        first: 1,
        every: 1,
    };
}

/// The stretch: a task goes to sleep, and its CPU halts. The other one wakes it and keeps its CPU.
fn sleeps<W: Sharing>(tries: &mut Tries, goes_wrong: bool) {
    let parts = Parts {
        stretch: &|_| tasks::sleep::<W>(),
        other: &|_| tasks::wake::<W>(0),
        ..Parts::NONE
    };
    let name = format_args!("sleeps way={}", W::NAME);
    stop_everywhere::<W>(tries, [2, 2], name, goes_wrong, &parts);
}

/// The stretch: a task looks for something, waits for it in a list and sleeps. The other one makes it
/// ready and wakes whoever is in the list.
fn looks_and_notes(tries: &mut Tries, how: Waits) {
    let list = List::NEW;
    let ready = AtomicU64::new(0);
    let wakes = || tasks::act::<OneQueue>(|me| list.wake_first(me));
    let parts = Parts {
        stretch: &|place| {
            if how.has_to_sleep(&list, || ready.load(Acquire) >= place) {
                tasks::sleep::<OneQueue>();
            }
        },
        other: &|place| {
            ready.store(place, Release);
            wakes();
        },
        rescue: &wakes,
        ..Parts::NONE
    };
    let name = format_args!("waits_in_a_list how={how:?}");
    stop_everywhere::<OneQueue>(tries, [2, 2], name, how == Waits::LooksFirst, &parts);
}

type OneWatched = Watched<OneQueue>;
type FreeForAnybody = Lock<OneWatched, { handed::NEVER }>;

/// The stretch: a task takes a lock that the other one has, and sleeps until it is given back.
fn takes_a_lock(tries: &mut Tries) {
    let lock = FreeForAnybody::NEW;
    let parts = Parts {
        before_other: &|| {
            take::<OneWatched, _>(&lock);
        },
        stretch: &|_| {
            take::<OneWatched, _>(&lock);
        },
        behind_it: &|_| give_back::<OneWatched, _>(&lock),
        other: &|_| give_back::<OneWatched, _>(&lock),
        ..Parts::NONE
    };
    let name = format_args!("takes_a_lock other=gives_it_back");
    stop_everywhere::<OneWatched>(tries, [2, 2], name, false, &parts);
}

/// The stretch: a task gives a lock back for which a third one waits. That first makes it free and then wakes the
/// third one. The other one takes it meanwhile, if it is free, and otherwise waits behind the third one.
fn gives_a_lock_back(tries: &mut Tries) {
    const WAITS: usize = 2;

    let lock = FreeForAnybody::NEW;
    let [round, asked, had_it] = [const { AtomicU64::new(0) }; 3];
    let parts = Parts {
        before: &|| {
            let last = round.fetch_add(1, Relaxed);
            while had_it.load(Acquire) < last {
                tasks::give_up::<OneWatched>();
            }
            take::<OneWatched, _>(&lock);
            tasks::wake::<OneWatched>(WAITS);
            // It asks, does not get it, and then it has no CPU any more: it is in the list and sleeps.
            while asked.load(Acquire) <= last || tasks::runs(WAITS) {
                tasks::give_up::<OneWatched>();
            }
        },
        stretch: &|_| give_back::<OneWatched, _>(&lock),
        other: &|_| {
            take::<OneWatched, _>(&lock);
            give_back::<OneWatched, _>(&lock);
        },
        other_halts: true,
        third: &|| {
            tasks::sleep::<OneWatched>();
            asked.fetch_add(1, Release);
            take::<OneWatched, _>(&lock);
            give_back::<OneWatched, _>(&lock);
            had_it.fetch_add(1, Release);
        },
        at_end: &|| tasks::wake::<OneWatched>(WAITS),
        ..Parts::NONE
    };
    let name = format_args!("gives_a_lock_back other=takes_it");
    stop_everywhere::<OneWatched>(tries, [2, 3], name, false, &parts);
}

/// The stretch: a task waits for the end of a third one, and sleeps until then. The other one wakes that and gives
/// it its CPU, and so it ends there.
fn waits_for_the_end(tries: &mut Tries) {
    const ENDS: usize = 2;

    let [round, sleeps] = [const { AtomicU64::new(0) }; 2];
    let parts = Parts {
        before: &|| {
            let last = round.fetch_add(1, Relaxed);
            while sleeps.load(Acquire) <= last || tasks::runs(ENDS) {
                tasks::give_up::<OneWatched>();
            }
        },
        stretch: &|_| {
            tasks::claim_at_the_end::<OneWatched>(ENDS);
        },
        behind_it: &|_| tasks::start_claimed::<OneWatched>(ENDS, 0),
        other: &|_| {
            tasks::wake::<OneWatched>(ENDS);
            tasks::give_up::<OneWatched>();
        },
        third: &|| {
            sleeps.fetch_add(1, Release);
            tasks::sleep::<OneWatched>();
        },
        third_ends: true,
        at_end: &|| tasks::wake::<OneWatched>(ENDS),
        ..Parts::NONE
    };
    let name = format_args!("waits_for_the_end other=ends_it");
    stop_everywhere::<OneWatched>(tries, [2, 3], name, false, &parts);
}

/// The stretch: a task wakes the other one, which goes to sleep meanwhile.
fn wakes(tries: &mut Tries) {
    let parts = Parts {
        stretch: &|_| tasks::wake::<OneQueue>(1),
        other: &|_| tasks::sleep::<OneQueue>(),
        other_halts: true,
        ..Parts::NONE
    };
    let name = format_args!("wakes other=goes_to_sleep");
    stop_everywhere::<OneQueue>(tries, [2, 2], name, false, &parts);
}

/// The stretch: a task wakes one that sleeps, whose CPU has halted. The other one wakes the same one. It
/// has to come back from two sleeps, and not from a third one.
fn two_wake(tries: &mut Tries) {
    const SLEEPER: usize = 2;
    // The last place for which the other one has given its wakeup. `DONE` is also written for it.
    let [slept, other_woke] = [const { AtomicU64::new(0) }; 2];
    let parts = Parts {
        stretch: &|_| tasks::wake::<OneQueue>(SLEEPER),
        behind_it: &|place| {
            // Before that it is right if the third one sleeps and its CPU halts.
            while other_woke.load(Acquire) < place {
                core::hint::spin_loop();
            }
            let begin = cpu::now();
            while slept.load(Acquire) < 2 * place {
                if cpu::now().saturating_sub(begin) > apic::from_us(50_000)
                    && (0..3).any(tasks::halts_uncalled)
                    // This CPU can have been away since it looked for that, and after it they halt again.
                    && slept.load(Acquire) < 2 * place
                {
                    WRONG_AT.store(place, Relaxed);
                    tasks::call_all_others();
                    return;
                }
                core::hint::spin_loop();
            }
            // Time to come back once more, and to halt.
            let halts = tasks::halt_count();
            while cpu::now().saturating_sub(begin) < apic::from_us(20)
                && tasks::halt_count() == halts
            {
                core::hint::spin_loop();
            }
            if slept.load(Acquire) > 2 * place {
                WRONG_AT.store(place, Relaxed);
            }
        },
        other: &|place| {
            tasks::wake::<OneQueue>(SLEEPER);
            other_woke.store(place, Release);
        },
        third: &|| {
            tasks::sleep::<OneQueue>();
            slept.fetch_add(1, Release);
        },
        at_end: &|| tasks::wake::<OneQueue>(SLEEPER),
        ..Parts::NONE
    };
    let name = format_args!("wakes other=wakes_the_same");
    stop_everywhere::<OneQueue>(tries, [3, 3], name, false, &parts);
}

/// The stretch: a task goes to sleep, or gives up while a third one is ready. The other one wakes it and
/// gives up itself, and so its CPU takes it if it is in the queue. With a queue for each CPU only one that
/// has nothing else takes from another one, so there it sleeps.
fn loses_its_stack<W: Sharing>(tries: &mut Tries, goes_wrong: bool) {
    let has_to_sleep = W::Way::TAKES.is_some();
    let wakes_other = || {
        if has_to_sleep {
            tasks::wake::<W>(1);
        }
    };
    let sleeps = Parts {
        stretch: &|_| tasks::sleep::<W>(),
        behind_it: &|_| wakes_other(),
        other: &|_| {
            tasks::wake::<W>(0);
            if has_to_sleep {
                tasks::sleep::<W>();
            } else {
                tasks::give_up::<W>();
            }
        },
        other_halts: has_to_sleep,
        other_waits: matches!(W::Way::SAVED, Saved::WaitedFor | Saved::LockHeld),
        ..Parts::NONE
    };
    let gives_up = Parts {
        stretch: &|_| tasks::give_up::<W>(),
        // Uses up the wakeup.
        behind_it: &|_| {
            tasks::sleep::<W>();
            wakes_other();
        },
        third: &|| {
            tasks::give_up::<W>();
            // The CPU may come from the stretch.
            trap_off();
        },
        ..sleeps
    };
    // The third one has to be in the queue of the CPU that is stopped. So that one wakes it.
    let gives_up_in_own_queue = Parts {
        before: &|| tasks::wake::<W>(2),
        third: &|| {
            tasks::sleep::<W>();
            trap_off();
            // It may have been taken instead of the first one.
            DONE.fetch_max(BEGIN.load(Acquire), Release);
        },
        at_end: &|| tasks::wake::<W>(2),
        ..gives_up
    };
    let gives_up = match (W::Way::QUEUES, W::Way::WOKEN) {
        (Queues::One, _) => Some(gives_up),
        (_, Woken::WhereItIsWoken) => Some(gives_up_in_own_queue),
        _ => None,
    };
    let name = format_args!("sleeps other=takes_it way={}", W::NAME);
    stop_everywhere::<W>(tries, [2, 2], name, goes_wrong, &sleeps);
    if let Some(parts) = gives_up {
        in_halves::<W>(tries, "gives_up other=takes_it", goes_wrong, &parts);
    }
}

/// Each place begins at the start of the stretch, so the time grows with the square of the places. `give_up` has the
/// most of them. So one try has every second place, and another one those between. Here a third task is ready.
fn in_halves<W: Sharing>(tries: &mut Tries, what: &str, goes_wrong: bool, parts: &Parts) {
    for first in [1, 2] {
        let name = format_args!("{what} half={first} way={}", W::NAME);
        let parts = Parts {
            first,
            every: 2,
            ..*parts
        };
        stop_everywhere::<W>(tries, [2, 3], name, goes_wrong, &parts);
    }
}

/// Two stretches of what a task calls with interrupts on: calls that come back at once, and `give_up` while a third
/// one is ready. At each place the timer of its own CPU comes and takes that from it, and it goes on with another one.
/// What it has read of the first CPU must not be used then. That does harm only where the task changes: before that
/// the stretch passes such a mistake.
///
/// Without KVM an interrupt comes only between two blocks of instructions, and turning them off does not end
/// one. So a mistake there never shows by chance. With the flag set each instruction is a block.
///
/// These calls are in them: `wake`, `sleep` when the wakeup is there already, `claim` and `give_up`. The others are
/// not: `sleep` without a wakeup, `sleep_until`, `start_claimed`, and `claim_at_the_end`, for which see
/// `waits_for_the_end`.
fn own_timer<W: Sharing>(tries: &mut Tries) {
    const FIRST: usize = 0;

    let [its_cpu, its_cuts] = [const { AtomicU64::new(0) }; 2];
    let parts = Parts {
        before: &|| {
            // The third one has to be inside `give_up`, and comes back from there to `trap_off`. If the timer
            // has cut it off it would come back through the handler, and the flag would be lost.
            tasks::give_up::<W>();
            its_cpu.store(tasks::cpu_of(FIRST) as u64, Relaxed);
            its_cuts.store(tasks::cuts_of(FIRST), Relaxed);
        },
        behind_it: &|place| {
            if tasks::cpu_of(FIRST) as u64 != its_cpu.load(Relaxed) {
                DONE_AT.store(place, Relaxed);
            } else if tasks::cuts_of(FIRST) != its_cuts.load(Relaxed) {
                // The third one keeps the CPU until this is done, so it cannot have come back to it.
                WRONG_AT.store(place, Relaxed);
            }
        },
        // Has the other CPU. The third task gets the one of the first and keeps it, so the first one comes
        // here.
        other: &|place| {
            while DONE.load(Acquire) < place {
                if !tasks::runs(FIRST) {
                    tasks::give_up::<W>();
                }
                core::hint::spin_loop();
            }
        },
        third: &|| {
            if DONE.load(Acquire) >= BEGIN.load(Acquire) {
                tasks::give_up::<W>();
                // The CPU may come from the stretch.
                trap_off();
            }
            core::hint::spin_loop();
        },
        own_timer: true,
        ..Parts::NONE
    };
    let come_back = Parts {
        stretch: &|_| {
            // The second one finds the wakeup of the first and comes back at once.
            tasks::wake::<W>(FIRST);
            tasks::sleep::<W>();
            tasks::claim::<W>(FIRST);
        },
        ..parts
    };
    let gives_up = Parts {
        stretch: &|_| tasks::give_up::<W>(),
        ..parts
    };
    let name = format_args!("wakes_sleeps_claims other=own_timer way={}", W::NAME);
    stop_everywhere::<W>(tries, [2, 3], name, false, &come_back);
    in_halves::<W>(tries, "gives_up other=own_timer", false, &gives_up);
}

/// The last place for which the stretch was seen at its end, which is a halt or `trap_off`, with the flag
/// still set. Otherwise the flag was lost on the way, and nobody was stopped at the places behind that.
static AT_END: AtomicU64 = AtomicU64::new(0);
/// Instructions of the stretch so far.
static STEPS: AtomicU64 = AtomicU64::new(0);
/// The number of the place where the CPU is to be stopped, from 1 on, and its address.
static CHOSEN: AtomicU64 = AtomicU64::new(0);
static ADDRESS: AtomicU64 = AtomicU64::new(0);
/// For which place the other one may begin, and for which it is done.
static BEGIN: AtomicU64 = AtomicU64::new(0);
static DONE: AtomicU64 = AtomicU64::new(0);
static OTHER_HALTS: AtomicBool = AtomicBool::new(false);
static OWN_TIMER: AtomicBool = AtomicBool::new(false);
/// The last place at which the other one got as far as it can before the stretch went on. At the others,
/// `not_done`, it waited longer than `LIMIT_US` in `let_other_begin`. Looked at once, with 3 CPUs without KVM
/// and locks that note who has them: at all of these places the stopped CPU had a lock, or was about to
/// take it or to give it back. Only with `WaitedFor` it had none at most of them: there the other one waits
/// for the stack.
///
/// The places are instructions, and those come from the compiler. Their number says nothing about another
/// version.
static DONE_AT: AtomicU64 = AtomicU64::new(0);
/// The last place at which one of them did not come back, or the other one wanted to go to a stack that the
/// stopped CPU had not left.
static WRONG_AT: AtomicU64 = AtomicU64::new(0);

/// As many CPUs and tasks as `counts` says.
fn stop_everywhere<W: Sharing>(
    tries: &mut Tries,
    counts: [usize; 2],
    name: Arguments,
    goes_wrong: bool,
    parts: &Parts,
) {
    if !tries.may_run::<W>() {
        return;
    }
    for counter in [&CHOSEN, &BEGIN, &DONE, &DONE_AT, &WRONG_AT, &AT_END] {
        counter.store(0, Relaxed);
    }
    OWN_TIMER.store(parts.own_timer, Relaxed);
    OTHER_HALTS.store(parts.other_halts, Relaxed);
    let [cpus, count] = counts;
    // For one that comes back later than this it looks why. If that is expected at many places, sooner.
    // Either it has no CPU, and one halts that nobody has called since: then the wakeup was lost. Or the other
    // CPU is only late. While it has one, a third CPU may halt uncalled and be right: nothing is ready for it.
    let limit = apic::from_us(if goes_wrong { 5000 } else { 50_000 });
    let [late, latest, late_cpu] = [const { AtomicU64::new(0) }; 3];
    let comes_back = |place: u64, other: usize, is_back: &dyn Fn() -> bool| {
        let begin = cpu::now();
        let [mut is_late, mut is_lost] = [false; 2];
        while !is_back() {
            if !is_lost && cpu::now().saturating_sub(begin) > limit {
                // The last look is for a CPU that was away since the one before, and the other one is back.
                if !tasks::runs(other) && (0..cpus).any(tasks::halts_uncalled) && !is_back() {
                    is_lost = true;
                    WRONG_AT.store(place, Relaxed);
                    (parts.rescue)();
                } else {
                    is_late = true;
                }
            }
            core::hint::spin_loop();
        }
        if is_late && !is_lost {
            late.fetch_add(1, Relaxed);
            let time = cpu::now().saturating_sub(begin);
            if time > latest.fetch_max(time, Relaxed) {
                late_cpu.store(tasks::cpu_of(other) as u64, Relaxed);
            }
        }
    };
    let [waits, behind, looked] = [const { AtomicU64::new(0) }; 3];
    let [places, done, wrong, wrong_later, first, last] = [const { AtomicU64::new(0) }; 6];
    let finished = AtomicBool::new(false);
    let to_the_end = AtomicBool::new(false);

    let all_places = || (parts.first..).step_by(parts.every as usize);
    let stepped = || {
        for place in all_places() {
            while waits.load(Acquire) < place {
                core::hint::spin_loop();
            }
            (parts.before)();
            STEPS.store(0, Relaxed);
            CHOSEN.store(place, Relaxed);
            trap_on();
            (parts.stretch)(place);
            trap_off();
            // If the other one has taken this task, it has no CPU itself now.
            DONE.store(place, Release);
            let is_over = STEPS.load(Relaxed) < place;
            // If nobody was stopped the other one begins now, unless the halt has let it.
            BEGIN.store(place, Release);
            (parts.behind_it)(place);
            behind.store(place, Release);
            comes_back(place, 1, &|| looked.load(Acquire) >= place);
            let is_wrong = WRONG_AT.load(Relaxed) == place;
            let was_done = DONE_AT.load(Relaxed) == place;
            if is_wrong && was_done {
                let address = ADDRESS.load(Relaxed);
                if wrong.fetch_add(1, Relaxed) == 0 {
                    first.store(address, Relaxed);
                }
                last.store(address, Relaxed);
            }
            // The other one was done later, or nobody was stopped: where the stretch was when it went
            // wrong is not known.
            wrong_later.fetch_add(u64::from(is_wrong && !was_done), Relaxed);
            if is_over {
                places.store((place - parts.first) / parts.every, Relaxed);
                to_the_end.store(AT_END.load(Acquire) == place, Relaxed);
                finished.store(true, Release);
                (parts.at_end)();
                return;
            }
            done.fetch_add(u64::from(was_done), Relaxed);
        }
    };
    let other = || {
        for place in all_places() {
            (parts.before_other)();
            waits.store(place, Release);
            while BEGIN.load(Acquire) < place {
                if finished.load(Acquire) {
                    return;
                }
                core::hint::spin_loop();
            }
            (parts.other)(place);
            DONE.store(place, Release);
            comes_back(place, 0, &|| behind.load(Acquire) >= place);
            looked.store(place, Release);
        }
    };
    let work = |task| match task {
        0 => stepped(),
        1 => other(),
        _ => {
            while !finished.load(Acquire) {
                (parts.third)();
                if parts.third_ends {
                    return;
                }
            }
        }
    };
    let ran = tasks::on::<W>(cpus, count, "steps", LIMIT_US, NO_END, &work);
    let [places, done, wrong, wrong_later, first, last] =
        [places, done, wrong, wrong_later, first, last].map(AtomicU64::into_inner);
    print!(
        "STEPS {name} places={places} to_the_end={} done_meanwhile={done} wrong={wrong} not_done={} \
         wrong_later={wrong_later}",
        to_the_end.load(Relaxed),
        places - done
    );
    if wrong > 0 {
        print!(" from={first:#x} to={last:#x}");
    }
    let late = late.into_inner();
    if late > 0 {
        print!(
            " late={late} latest_us={} waited_for_cpu={}",
            apic::to_us(latest.into_inner()),
            late_cpu.into_inner()
        );
    }
    let as_expected = if goes_wrong {
        wrong >= ENOUGH
    } else {
        ran.ended == count && wrong + wrong_later == 0
    };
    let least_done = if parts.other_waits {
        // It has to wait at most of them. The least that was seen is 88 of 555.
        places / 8
    } else if W::Way::SAVED == Saved::LockHeld {
        // The lock of the queue is held until `left`, so the second one can be done at about half of the
        // places. At some of them the machine underneath takes its CPU away.
        places / 4
    } else {
        places / 2
    };
    let enough_done = if parts.own_timer {
        // In `give_up` interrupts are off at nearly all places. There the timer comes behind the switch, to the third
        // one, and by chance the first one goes on with the same CPU or with the other one.
        let cut_off = tasks::cuts_of(0);
        print!(" cut_off={cut_off}");
        cut_off >= ENOUGH
    } else {
        done > least_done
    };
    let meets = W::Way::SAVED == Saved::NotLookedAt;
    tries.may_last = goes_wrong;
    tries.ends_with(as_expected && to_the_end.into_inner() && enough_done, meets);
}

pub fn trap_on() {
    // SAFETY: the debug exception has a handler that comes back.
    unsafe { asm!("pushfq", "or qword ptr [rsp], {}", "popfq", const TRAP) };
}

pub fn trap_off() {
    let flags: u64;
    // SAFETY: as above.
    unsafe {
        asm!("pushfq", "mov {}, [rsp]", "and qword ptr [rsp], ~{}", "popfq", out(reg) flags, const TRAP);
    }
    if flags & TRAP != 0 {
        AT_END.store(CHOSEN.load(Relaxed), Release);
    }
}

/// Handler of the debug exception.
extern "C" fn after_instruction(at: &mut Interrupted) {
    const STI: u8 = 0xfb;
    const HLT: u8 = 0xf4;

    let place = STEPS.load(Relaxed) + 1;
    STEPS.store(place, Relaxed);
    if place == CHOSEN.load(Relaxed) {
        at.rflags &= !TRAP;
        ADDRESS.store(at.rip, Relaxed);
        if OWN_TIMER.load(Relaxed) {
            BEGIN.store(place, Release);
            tasks::cut_off_now();
        } else {
            let_other_begin(place);
        }
        return;
    }
    // SAFETY: the next instructions of the kernel. They can be read, and are not the last of its image.
    let next = unsafe { (at.rip as *const [u8; 2]).read_unaligned() };
    // With the flag set the CPU may not halt. And behind `sti` the exception would let an interrupt in
    // that otherwise waits for the `hlt`.
    if next[0] == HLT || next == [STI, HLT] {
        at.rflags &= !TRAP;
        AT_END.store(CHOSEN.load(Relaxed), Release);
        BEGIN.store(CHOSEN.load(Relaxed), Release);
    }
}

/// Comes back when it is as far as it can get.
fn let_other_begin(place: u64) {
    /// Longer than it takes.
    const LIMIT_US: u64 = 1000;

    let [met, halts] = [tasks::met_count(), tasks::halt_count()];
    let begin = cpu::now();
    BEGIN.store(place, Release);
    while cpu::now().saturating_sub(begin) < apic::from_us(LIMIT_US) {
        let meets = tasks::met_count() != met;
        if meets {
            WRONG_AT.store(place, Relaxed);
        }
        let has_halted = OTHER_HALTS.load(Relaxed) && tasks::halt_count() != halts;
        if meets || has_halted || DONE.load(Acquire) >= place {
            DONE_AT.store(place, Relaxed);
            return;
        }
        core::hint::spin_loop();
    }
}
