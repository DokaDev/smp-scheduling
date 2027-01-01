// SPDX-License-Identifier: GPL-2.0-or-later
//! Counts the locked instructions in each path of the library, with nobody else there. On x86 these are
//! the exchanges, the additions, and the sequentially consistent writes and fences. Reads and ordinary
//! writes are not counted. What a cache line on its way takes is not in here.

use std::cell::Cell;
use std::marker::PhantomData;
use std::process::ExitCode;
use std::sync::atomic::Ordering::{self, SeqCst};
use std::sync::atomic::{self, AtomicUsize};

use smp_locks::Lock;
use smp_locks::exchange::Exchange;
use smp_locks::mcs::Mcs;
use smp_locks::memory::{Memory, Real, RealPlain, Word};
use smp_locks::ticket::Ticket;
use smp_scheduling::waiters::Waiters;
use smp_scheduling::way::{OneQueue, Way};
use smp_scheduling::{Here, Next, Scheduler, Why};

thread_local! {
    static LOCKED: Cell<usize> = const { Cell::new(0) };
}

fn locked() {
    LOCKED.set(LOCKED.get() + 1);
}

/// The real memory, and counts.
struct Counting;

struct Counted(AtomicUsize);

impl Memory for Counting {
    type Word = Counted;
    type Plain = RealPlain;
    type OwnWord = Counted;
    type OwnPlain = <Real as Memory>::OwnPlain;

    fn fence(order: Ordering) {
        if order == SeqCst {
            locked();
        }
        atomic::fence(order);
    }

    fn pause() {
        unreachable!("nobody else is there");
    }
}

impl Word for Counted {
    const ZERO: Self = Self(AtomicUsize::new(0));

    fn load(&self, order: Ordering) -> usize {
        self.0.load(order)
    }

    fn store(&self, value: usize, order: Ordering) {
        if order == SeqCst {
            locked();
        }
        self.0.store(value, order);
    }

    fn swap(&self, value: usize, order: Ordering) -> usize {
        locked();
        self.0.swap(value, order)
    }

    fn compare_exchange(
        &self,
        old: usize,
        new: usize,
        success: Ordering,
        failure: Ordering,
    ) -> Result<usize, usize> {
        locked();
        self.0.compare_exchange(old, new, success, failure)
    }

    fn fetch_add(&self, value: usize, order: Ordering) -> usize {
        locked();
        self.0.fetch_add(value, order)
    }
}

const CPUS: usize = 2;
const TASKS: usize = 4;

/// CPU 0 runs task 0, the others are free, CPU 1 has halted.
struct Set<L: Lock<Counting>, W: Way> {
    scheduler: Box<Scheduler<Counting, L, W, CPUS, TASKS>>,
    waiters: Box<Waiters<Counting, L, CPUS>>,
    way: PhantomData<W>,
}

type At<'a, L, W> = Here<'a, Counting, L, W, CPUS, TASKS>;

impl<L: Lock<Counting>, W: Way> Set<L, W> {
    fn new() -> Self {
        let set = Self {
            scheduler: Box::new(Scheduler::NEW),
            waiters: Box::new(Waiters::NEW),
            way: PhantomData,
        };
        let here = set.on(0);
        set.more(0);
        assert_eq!(here.next(Why::Idle, 0), Next::Run(0));
        assert!(here.left().is_empty());
        set
    }

    fn on(&self, cpu: usize) -> At<'_, L, W> {
        // SAFETY: there is only this thread, which goes from one CPU to the other between the calls, and
        // the scheduler lies in a box.
        unsafe { self.scheduler.here(cpu) }
    }

    /// One more ready task.
    fn more(&self, task: usize) {
        assert!(self.on(0).claim(task));
        let _ = self.on(0).start(task, 0);
    }
}

fn count(work: impl FnOnce()) -> usize {
    let before = LOCKED.get();
    work();
    LOCKED.get() - before
}

/// One number for each row of `ROWS`.
fn costs<L: Lock<Counting>, W: Way>() -> [usize; ROWS.len()] {
    let set = Set::<L, W>::new;
    let switch = |set: &Set<L, W>, why, to| {
        let here = set.on(0);
        assert_eq!(here.next(why, 0), to);
        let _ = here.left();
    };
    let asleep = || {
        let set = set();
        switch(&set, Why::Sleeps, Next::Nothing);
        set
    };
    [
        {
            let set = set();
            count(|| assert_eq!(set.on(0).next(Why::GivesUp, 0), Next::Same))
        },
        {
            let set = set();
            set.more(1);
            count(|| switch(&set, Why::GivesUp, Next::Run(1)))
        },
        {
            let set = set();
            set.more(1);
            count(|| switch(&set, Why::Sleeps, Next::Run(1)))
        },
        {
            let set = set();
            assert!(set.on(0).wake(0).is_empty());
            count(|| assert_eq!(set.on(0).next(Why::Sleeps, 0), Next::Same))
        },
        {
            let set = asleep();
            count(|| assert!(set.on(0).wake(0).is_empty()))
        },
        {
            let set = asleep();
            assert!(set.on(1).about_to_halt());
            count(|| assert_eq!(set.on(0).wake(0).next(), Some(1)))
        },
        {
            let set = set();
            count(|| assert!(set.on(1).wake(0).is_empty()))
        },
        {
            let set = set();
            set.more(1);
            count(|| switch(&set, Why::Ends, Next::Run(1)))
        },
        {
            let set = set();
            count(|| set.more(1))
        },
        {
            let set = set();
            count(|| assert!(set.on(1).about_to_halt()))
        },
        {
            let set = set();
            count(|| {
                set.waiters.enter(&set.on(0));
                assert!(set.waiters.leave(&set.on(0)));
            })
        },
        {
            let set = set();
            count(|| assert!(set.waiters.enter_unless(&set.on(0), || false)))
        },
        {
            let set = set();
            count(|| assert!(set.waiters.wake_first(&set.on(0)).is_empty()))
        },
    ]
}

const ROWS: [&str; 13] = [
    "gives up, nobody else is ready",
    "gives up for another one",
    "sleeps, another one runs",
    "is about to sleep, but a wakeup has come",
    "wakes one that sleeps",
    "the same, and a CPU has halted",
    "wakes one that is not asleep yet",
    "ends, another one runs",
    "starts one",
    "last look before halting",
    "notes in a list that it waits, and leaves it",
    "looks and notes at once",
    "wakes the first of a list, nobody waits",
];

fn main() -> ExitCode {
    // With a lock that takes one locked instruction to take and none to give back. Mcs takes one more
    // to give back, so it costs twice as much wherever there is a lock.
    let columns = [
        ("one queue", costs::<Ticket<Counting>, OneQueue>()),
        ("exchange", costs::<Exchange<Counting>, OneQueue>()),
        ("mcs", costs::<Mcs<Counting>, OneQueue>()),
    ];
    print!("{:46}", "locked instructions, without rivals");
    for (name, _) in &columns {
        print!("{name:>12}");
    }
    println!();
    for (row, text) in ROWS.iter().enumerate() {
        print!("{text:46}");
        for (_, costs) in &columns {
            print!("{:>12}", costs[row]);
        }
        println!();
    }
    ExitCode::SUCCESS
}
