// SPDX-License-Identifier: GPL-2.0-or-later
//! The turns between two times at which a CPU compares its queue with the others, if they are by chance.
//! The comparison with the rules takes them from the library, so it does not see whether they are.

use smp_locks::memory::Real;
use smp_locks::ticket::Ticket;
use smp_scheduling::way::{EVENS, Evens, Queues, Way};
use smp_scheduling::{Next, Scheduler, Time, Why};

const TURN: usize = 1000;
const DRAWS: usize = 10_000;

struct ByChance<const AROUND: usize>;

impl<const AROUND: usize> Way for ByChance<AROUND> {
    const QUEUES: Queues = Queues::Each;
    const EVENS: Option<Evens> = Some(Evens {
        around: AROUND,
        ..EVENS
    });
}

/// For each of four CPUs what it draws, if it compares for the first time at `start`.
fn rows<const AROUND: usize>(start: Time) -> Vec<Vec<usize>> {
    let scheduler: Scheduler<Real, Ticket<Real>, ByChance<AROUND>, 4, 1> = Scheduler::NEW;
    scheduler.set_turn(TURN);
    let row = |cpu| {
        // SAFETY: there is one thread, and the scheduler is not moved any more.
        let here = unsafe { scheduler.here(cpu) };
        let mut now = start;
        let draw = |_| {
            assert_eq!(here.next(Why::Idle, now), Next::Same);
            // SAFETY: as above.
            let again = unsafe { scheduler.evens_at(cpu) }.expect("it compares");
            let turns = (again - now) / TURN;
            now = again;
            turns
        };
        (0..DRAWS).map(draw).collect()
    };
    (0..4).map(row).collect()
}

fn each_comes_equally_often<const AROUND: usize>() {
    let (least, most) = (EVENS.every - AROUND, EVENS.every + AROUND);
    for (cpu, row) in rows::<AROUND>(1_000_000).iter().enumerate() {
        let mut counts = vec![0_usize; most + 1];
        for turns in row {
            assert!((least..=most).contains(turns), "CPU {cpu} waits {turns}");
            counts[*turns] += 1;
        }
        let share = DRAWS / (2 * AROUND + 1);
        for count in &counts[least..] {
            // At least four standard deviations.
            assert!(
                count.abs_diff(share) < share / 10,
                "CPU {cpu}, how often 0, 1, ...: {counts:?}"
            );
        }
    }
}

#[test]
fn all_distances_come_equally_often() {
    each_comes_equally_often::<1>();
    each_comes_equally_often::<2>();
    each_comes_equally_often::<3>();
}

#[test]
fn no_two_rows_are_the_same() {
    // The machine was started three times, and two of the times are as near as they can be.
    let starts = [1_000_000, 1_000_001, 123_456_789_012];
    let rows: Vec<_> = starts.into_iter().flat_map(rows::<2>).collect();
    for (number, one) in rows.iter().enumerate() {
        for other in &rows[..number] {
            let same = one.iter().zip(other).filter(|(one, other)| one == other);
            let same = same.count();
            // One of five is what chance gives.
            assert!(same < DRAWS / 4, "{same} of {DRAWS} are the same");
        }
    }
}
