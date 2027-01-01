// SPDX-License-Identifier: GPL-2.0-or-later
//! Whether a CPU is noted as halted, asked from outside, for each place where the notes can be.

use smp_locks::memory::Real;
use smp_locks::ticket::Ticket;
use smp_scheduling::way::{
    Both, EVENS, EveningOut, Evens, Fixed, Halted, LockHeld, OneQueue, PassedOver, Queues, TAKES,
    Takes, Taking, WaitedFor, Way, Woken,
};
use smp_scheduling::{Next, Scheduler, Why};

/// The one that halts. No other one does.
const HALTS: usize = 2;
const CPUS: usize = 4;

fn is_noted_until_it_is_called<W: Way>() {
    type Tried<W> = Scheduler<Real, Ticket<Real>, W, CPUS, 2>;
    let scheduler: &'static Tried<W> = Box::leak(Box::new(Scheduler::NEW));
    scheduler.set_turn(1000);
    // SAFETY: there is one thread, and the scheduler stays where it is.
    let here = |cpu| unsafe { scheduler.here(cpu) };
    let noted = || {
        let all = |asks| (0..CPUS).filter(move |cpu| here(asks).is_noted_halted(*cpu));
        let first: Vec<_> = all(0).collect();
        // Whoever asks, and asking changes nothing.
        for asks in 0..CPUS {
            assert!(all(asks).eq(first.iter().copied()));
        }
        first
    };
    for (task, cpu) in [(0, HALTS), (1, 0)] {
        assert!(here(cpu).claim(task));
        assert!(here(cpu).start(task, cpu).is_empty());
        assert_eq!(here(cpu).next(Why::Idle, 0), Next::Run(task));
        assert!(here(cpu).left().is_empty());
    }
    assert_eq!(here(HALTS).next(Why::Sleeps, 0), Next::Nothing);
    assert!(here(HALTS).left().is_empty());
    assert_eq!(here(HALTS).next(Why::Idle, 0), Next::Same);
    assert!(noted().is_empty());
    assert!(here(HALTS).about_to_halt());
    assert_eq!(noted(), [HALTS]);
    assert!(here(0).wake(0).eq([HALTS]));
    assert!(noted().is_empty());
    // The next time it goes on without having been called.
    assert_eq!(here(HALTS).next(Why::Idle, 0), Next::Run(0));
    assert!(here(HALTS).left().is_empty());
    assert_eq!(here(HALTS).next(Why::Sleeps, 0), Next::Nothing);
    assert!(here(HALTS).left().is_empty());
    assert!(here(HALTS).about_to_halt());
    assert_eq!(noted(), [HALTS]);
    assert_eq!(here(HALTS).next(Why::Idle, 0), Next::Same);
    assert!(noted().is_empty());
}

#[test]
fn behind_the_lock_of_the_one_queue() {
    is_noted_until_it_is_called::<OneQueue>();
    is_noted_until_it_is_called::<PassedOver>();
    is_noted_until_it_is_called::<WaitedFor>();
    is_noted_until_it_is_called::<LockHeld>();
}

#[test]
fn behind_the_lock_of_its_queue() {
    is_noted_until_it_is_called::<Fixed>();
    is_noted_until_it_is_called::<EveningOut>();
}

struct EveningOutToHalted;

impl Way for EveningOutToHalted {
    const QUEUES: Queues = Queues::Each;
    const EVENS: Option<Evens> = Some(EVENS);
    const WOKEN: Woken = Woken::ToHalted;
}

#[test]
fn in_a_word_of_its_own() {
    is_noted_until_it_is_called::<Taking>();
    is_noted_until_it_is_called::<Both>();
    is_noted_until_it_is_called::<EveningOutToHalted>();
}

struct TakingOneWord;

impl Way for TakingOneWord {
    const QUEUES: Queues = Queues::Each;
    const TAKES: Option<Takes> = Some(TAKES);
    const HALTED: Halted = Halted::OneWord;
}

#[test]
fn in_one_word_for_all() {
    is_noted_until_it_is_called::<TakingOneWord>();
}
