// SPDX-License-Identifier: GPL-2.0-or-later
//! Two CPUs wake a task each, and two have halted. Both have to be called, whenever the one comes in between
//! the steps of the other. With four CPUs the explorer does not come to an end.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use smp_locks::memory::{Memory, Real, Word};
use smp_locks::ticket::Ticket;
use smp_scheduling::way::{Halted, Queues, TAKES, Takes, Taking, Way};
use smp_scheduling::{Next, Scheduler, Why};

type Work = Box<dyn FnOnce()>;

// What another CPU does, and after how many loads.
thread_local!(static COMES: RefCell<Option<(usize, Work)>> = const { RefCell::new(None) });

/// The real memory for one thread, in which another CPU comes in between after a load.
struct Between;

struct Watched(AtomicUsize);

impl Memory for Between {
    type Word = Watched;
    type Plain = <Real as Memory>::Plain;
    type OwnWord = Watched;
    type OwnPlain = <Real as Memory>::OwnPlain;

    fn fence(order: Ordering) {
        Real::fence(order);
    }

    fn pause() {
        unreachable!("nobody holds a lock that the other one wants");
    }
}

impl Word for Watched {
    const ZERO: Self = Self(AtomicUsize::new(0));

    fn load(&self, order: Ordering) -> usize {
        let value = self.0.load(order);
        match COMES.take() {
            Some((0, work)) => work(),
            Some((loads, work)) => COMES.set(Some((loads - 1, work))),
            None => {}
        }
        value
    }

    fn store(&self, value: usize, order: Ordering) {
        self.0.store(value, order);
    }

    fn swap(&self, value: usize, order: Ordering) -> usize {
        self.0.swap(value, order)
    }

    fn compare_exchange(
        &self,
        old: usize,
        new: usize,
        success: Ordering,
        failure: Ordering,
    ) -> Result<usize, usize> {
        self.0.compare_exchange(old, new, success, failure)
    }

    fn fetch_add(&self, value: usize, order: Ordering) -> usize {
        self.0.fetch_add(value, order)
    }
}

struct TakingOneWord;

impl Way for TakingOneWord {
    const QUEUES: Queues = Queues::Each;
    const TAKES: Option<Takes> = Some(TAKES);
    const HALTED: Halted = Halted::OneWord;
}

/// Whether the second one came at all: there may be fewer loads.
fn both_are_called<W: Way>(loads: usize) -> bool {
    type Tried<W> = Scheduler<Between, Ticket<Between>, W, 4, 4>;
    let scheduler: &'static Tried<W> = Box::leak(Box::new(Scheduler::NEW));
    scheduler.set_turn(1000);
    // SAFETY: there is one thread, and the scheduler stays where it is.
    let here = |cpu| unsafe { scheduler.here(cpu) };
    for cpu in 0..2 {
        // The first one sleeps, the second one runs.
        for task in [cpu, cpu + 2] {
            assert!(here(cpu).claim(task));
            assert!(here(cpu).start(task, cpu).is_empty());
        }
        assert_eq!(here(cpu).next(Why::Idle, 0), Next::Run(cpu));
        assert!(here(cpu).left().is_empty());
        assert_eq!(here(cpu).next(Why::Sleeps, 0), Next::Run(cpu + 2));
        assert!(here(cpu).left().is_empty());
    }
    for cpu in 2..4 {
        assert_eq!(here(cpu).next(Why::Idle, 0), Next::Same);
        assert!(here(cpu).about_to_halt());
    }
    let second = Rc::new(Cell::new(None));
    let calls = Rc::clone(&second);
    let wakes = move || calls.set(Some(here(1).wake(1).collect::<Vec<_>>()));
    COMES.set(Some((loads, Box::new(wakes))));
    let mut called: Vec<usize> = here(0).wake(0).collect();
    COMES.set(None);
    let Some(second) = second.take() else {
        return false;
    };
    called.extend(second);
    called.sort_unstable();
    assert_eq!(called, [2, 3], "the second one after {loads} loads");
    true
}

fn whenever_it_comes<W: Way>() {
    let times = (0..).take_while(|loads| both_are_called::<W>(*loads));
    assert!(times.count() > 1, "it never came in between");
}

#[test]
fn no_cpu_is_called_twice_and_none_is_forgotten() {
    whenever_it_comes::<Taking>();
    whenever_it_comes::<TakingOneWord>();
}
