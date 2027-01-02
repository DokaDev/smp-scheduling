// SPDX-License-Identifier: GPL-2.0-or-later
//! Prints the address of each instruction that a CPU runs from the call that gives up, sleeps or wakes up
//! to the place where it is back in a task. No other CPU uses the queues meanwhile. tools/instructions.py
//! looks the addresses up in the kernel.

use core::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

use smp_scheduling::way::{
    Both, EveningOut, Fixed, LockHeld, OneQueue, PassedOver, Taking, WaitedFor,
};

use super::LIMIT_US;
use super::steps::{trap_off, trap_on};
use crate::exceptions::{Interrupted, handle_debug};
use crate::tasks::{self, NO_END, Sharing, TakingHalf, ToHalted};
use crate::wake;

pub fn print() {
    assert!(wake::there() > 1, "a run for two CPUs or more");
    handle_debug(Some(note));
    of_way::<OneQueue>();
    of_way::<PassedOver>();
    of_way::<WaitedFor>();
    of_way::<LockHeld>();
    of_way::<Fixed>();
    of_way::<Taking>();
    of_way::<TakingHalf>();
    of_way::<ToHalted>();
    of_way::<EveningOut>();
    of_way::<Both>();
    handle_debug(None);
}

static ADDRESSES: [AtomicU64; 2048] = [const { AtomicU64::new(0) }; 2048];
static LENGTH: AtomicUsize = AtomicUsize::new(0);

/// After each instruction, with the address of the next one. One CPU at a time has the flag set.
extern "C" fn note(at: &mut Interrupted) {
    let place = LENGTH.load(Relaxed);
    ADDRESSES[place].store(at.rip, Relaxed);
    LENGTH.store(place + 1, Relaxed);
}

fn of_way<W: Sharing>() {
    path::<W>("gives_up", 1, || tasks::give_up::<W>());
    path::<W>("sleeps", 1, || tasks::sleep::<W>());
    path::<W>("wakes", 1, || tasks::wake::<W>(1));
    path::<W>("wakes_on_halted_cpu", 2, || tasks::wake::<W>(1));
}

/// The first of two tasks does this. If it loses the CPU, the path ends in the second one.
fn path<W: Sharing>(what: &str, cpus: usize, does: impl Fn() + Sync) {
    let is_woken = what.starts_with("wakes");
    let [sleeps, is_done] = [const { AtomicBool::new(false) }; 2];
    LENGTH.store(0, Relaxed);
    tasks::on::<W>(cpus, 2, "paths", LIMIT_US, NO_END, &|task| {
        if task == 1 && is_woken {
            tasks::sleep::<W>();
            return;
        }
        if task == 1 {
            while !is_done.load(Acquire) {
                tasks::give_up::<W>();
                trap_off();
                if sleeps.swap(false, Relaxed) {
                    tasks::wake::<W>(0);
                }
            }
            return;
        }
        // The other one has begun, or sleeps and its CPU has halted.
        tasks::give_up::<W>();
        while cpus > 1 && tasks::halt_count() == 0 {
            core::hint::spin_loop();
        }
        sleeps.store(what == "sleeps", Relaxed);
        trap_on();
        does();
        trap_off();
        is_done.store(true, Release);
    });
    let length = LENGTH.load(Relaxed);
    print!("PATH {what} way={} steps={length}", W::NAME);
    for address in &ADDRESSES[..length] {
        print!(" {:x}", address.load(Relaxed));
    }
    println!();
}
