// SPDX-License-Identifier: GPL-2.0-or-later
//! What others find while a CPU is about to take a lock: a report that asks where a task is, and CPUs that
//! look for a task while it is on the way from one queue to another.

use std::cell::RefCell;

use smp_locks::Lock;
use smp_locks::memory::Real;
use smp_scheduling::way::{
    Fixed, Many, OneQueue, PassedOver, Queues, TAKES, Takes, Taking, WaitedFor, Way,
};
use smp_scheduling::{Here, Next, Place, Scheduler, Why};

#[derive(Clone, Copy, PartialEq, Eq)]
enum At {
    Lock,
    Unlock,
}

type Look = Box<dyn Fn(At)>;

thread_local!(static LOOKS: RefCell<Option<Look>> = const { RefCell::new(None) });

fn look(at: At) {
    // Who looks may take a lock too, and then nobody looks.
    let Some(looks) = LOOKS.take() else { return };
    looks(at);
    LOOKS.set(Some(looks));
}

/// For one thread. Somebody looks each time it is taken, where a CPU would wait for it, and given back.
struct LookedAt;

impl Lock<Real> for LookedAt {
    const NEW: Self = Self;
    type Place = ();
    const NEW_PLACE: () = ();

    unsafe fn lock(&self, (): &()) {
        look(At::Lock);
    }

    unsafe fn unlock(&self, (): &()) {
        look(At::Unlock);
    }
}

type Tried<W> = Scheduler<Real, LookedAt, W, 2, 4>;

fn here<W: Way>(
    scheduler: &'static Tried<W>,
    cpu: usize,
) -> Here<'static, Real, LookedAt, W, 2, 4> {
    // SAFETY: there is one thread, and the scheduler stays where it is.
    unsafe { scheduler.here(cpu) }
}

fn place<W: Way>(scheduler: &Tried<W>, task: usize) -> Place {
    // SAFETY: there is one thread.
    unsafe { scheduler.place(task) }
}

/// CPU 0 runs task 0, and task 1 is ready there.
fn two_tasks<W: Way>() -> &'static Tried<W> {
    let scheduler: &Tried<W> = Box::leak(Box::new(Scheduler::NEW));
    scheduler.set_turn(1000);
    let first = here(scheduler, 0);
    for task in 0..2 {
        assert!(first.claim(task));
        assert!(first.start(task, 0).is_empty());
    }
    assert_eq!(first.next(Why::Idle, 0), Next::Run(0));
    assert!(first.left().is_empty());
    scheduler
}

/// Returns how many times `left` has taken a lock.
fn leaves<W: Way>(why: Why, after: Place) -> usize {
    thread_local!(static LOCKS: RefCell<usize> = const { RefCell::new(0) });
    let scheduler = two_tasks::<W>();
    assert_eq!(here(scheduler, 0).next(why, 1), Next::Run(1));
    let on_the_way = move || {
        assert_eq!(place(scheduler, 0), Place::Leaves(0), "{why:?}");
        assert_eq!(place(scheduler, 1), Place::Runs(0), "{why:?}");
    };
    on_the_way();
    LOCKS.set(0);
    LOOKS.set(Some(Box::new(move |at| {
        if at == At::Lock {
            on_the_way();
            LOCKS.set(LOCKS.take() + 1);
        }
    })));
    assert!(here(scheduler, 0).left().is_empty());
    LOOKS.set(None);
    assert_eq!(place(scheduler, 0), after, "{why:?}");
    LOCKS.take()
}

#[test]
fn a_task_is_found_while_left_waits() {
    fn puts_it_back<W: Way>() {
        assert_eq!(leaves::<W>(Why::GivesUp, Place::Ready), 1);
        assert_eq!(leaves::<W>(Why::Sleeps, Place::Sleeps), 0);
        assert_eq!(leaves::<W>(Why::Ends, Place::Free), 0);
    }
    puts_it_back::<OneQueue>();
    puts_it_back::<Fixed>();
    puts_it_back::<Taking>();
    // `next` has put it back.
    fn is_back<W: Way>() {
        assert_eq!(leaves::<W>(Why::GivesUp, Place::Ready), 0);
        assert_eq!(leaves::<W>(Why::Ends, Place::Free), 0);
    }
    is_back::<PassedOver>();
    is_back::<WaitedFor>();
}

#[test]
fn a_task_is_found_where_it_runs_before_left_is_done() {
    let scheduler = two_tasks::<OneQueue>();
    assert_eq!(here(scheduler, 0).next(Why::GivesUp, 1), Next::Run(1));
    LOOKS.set(Some(Box::new(move |at| {
        if at == At::Unlock {
            assert_eq!(here(scheduler, 1).next(Why::Idle, 1), Next::Run(0));
            assert_eq!(place(scheduler, 0), Place::Runs(1));
        }
    })));
    assert!(here(scheduler, 0).left().is_empty());
    LOOKS.set(None);
    assert_eq!(place(scheduler, 0), Place::Runs(1));
}

struct TakingHalf;

impl Way for TakingHalf {
    const QUEUES: Queues = Queues::Each;
    const TAKES: Option<Takes> = Some(Takes {
        many: Many::Half,
        ..TAKES
    });
}

#[test]
fn all_who_have_halted_while_tasks_were_on_the_way_are_called() {
    type Tried = Scheduler<Real, LookedAt, TakingHalf, 4, 5>;
    let scheduler: &Tried = Box::leak(Box::new(Scheduler::NEW));
    scheduler.set_turn(1000);
    // SAFETY: there is one thread, and the scheduler stays where it is.
    let here = |cpu| unsafe { scheduler.here(cpu) };
    for task in 0..5 {
        assert!(here(1).claim(task));
        assert!(here(1).start(task, 1).is_empty());
    }
    thread_local!(static LOCKS: RefCell<usize> = const { RefCell::new(0) });
    LOCKS.set(0);
    LOOKS.set(Some(Box::new(move |at| {
        if at != At::Lock {
            return;
        }
        LOCKS.set(LOCKS.take() + 1);
        // First the lock of the queue from which CPU 0 takes three, then that of its own one.
        if LOCKS.with_borrow(|locks| *locks != 2) {
            return;
        }
        // CPU 1 is done with the other two, and nobody finds anything.
        assert_eq!(here(1).next(Why::Idle, 0), Next::Run(3));
        assert!(here(1).left().is_empty());
        assert_eq!(here(1).next(Why::Ends, 0), Next::Run(4));
        assert!(here(1).left().is_empty());
        assert_eq!(here(1).next(Why::Ends, 0), Next::Nothing);
        assert!(here(1).left().is_empty());
        for cpu in 1..4 {
            assert_eq!(here(cpu).next(Why::Idle, 0), Next::Same);
            assert!(here(cpu).about_to_halt());
        }
    })));
    assert_eq!(here(0).next(Why::Idle, 0), Next::Run(0));
    LOOKS.set(None);
    // It runs one of the three.
    assert_eq!(here(0).left().count(), 2);
}
