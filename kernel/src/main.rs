// SPDX-License-Identifier: GPL-2.0-or-later
//! Started by the loader of uefi-elf-loader. Wakes all CPUs and lets them share tasks.
#![no_std]
#![no_main]

#[macro_use]
mod machine;
mod apic;
mod boot_info;
mod clocks;
mod cpu;
mod exceptions;
mod known;
mod measure;
mod memory;
mod report;
mod run;
mod segments;
mod stacks;
mod switch;
mod tasks;
mod tries;
mod wake;

use core::arch::{asm, naked_asm};

use boot_info::BootInfo;
use report::Limit;
use smp_scheduling::way::{OneQueue, WaitedForInTwoSteps};
use stacks::{STACKS, STRIDE};
use tasks::{Sharing, Watched};

/// Leaves the stack of the loader, which has no guard page. BootInfo stays in `rdi`.
#[unsafe(naked)]
#[unsafe(no_mangle)]
extern "C" fn _start(info: *const BootInfo) -> ! {
    naked_asm!(
        "lea rsp, [rip + {stacks} + {stride}]",
        "xor ebp, ebp",
        "call {main}",
        "ud2",
        stacks = sym STACKS,
        stride = const STRIDE,
        main = sym main,
    )
}

extern "C" fn main(info: *const BootInfo) -> ! {
    segments::start(0);
    cpu::start(0);
    machine::Serial::start();
    println!("\nKERNEL_START");
    exceptions::start();
    // SAFETY: the loader passes the mapped, aligned address of BootInfo.
    let info = unsafe { BootInfo::check(info) };
    println!(
        "KERNEL virt={:#x} phys={:#x} size={:#x}",
        info.kernel_virt_base, info.kernel_phys_base, info.kernel_size
    );
    memory::start(info);
    stacks::take_out_guards();
    if cfg!(feature = "no-x2apic") {
        let limit = Limit::NoX2apic as u64;
        report::expect(report::LIMIT, limit..limit + 1, 1);
    }
    apic::start();
    wake::try_timer();
    let woken = wake::all(info);
    let mut good = wake::print(&woken);
    on_purpose(info);
    let apart = clocks::compare(true);
    good &= apart.is_good;
    good &= apic::do_messages_come();
    // With KVM nothing is tried on CPUs that are not what they should be.
    if !cfg!(feature = "wake") && (good || cpu::is_emulated()) {
        good &= measure::all().unwrap_or_else(tries::all);
    }
    if !wake::nobody_came_late(&woken) {
        println!("CAME_LATE a CPU that was not waited for any more NOT_EXPECTED");
        good = false;
    }
    // With KVM a clock can be ahead after a halt, see `clocks`. So that is printed only.
    println!(
        "APART before_ns={} after_ns={}",
        apic::to_ns(apart.most),
        apic::to_ns(clocks::compare(false).most)
    );
    good &= apic::are_rates_right();
    let timers = apic::timers();
    // Each comes once at most for each time that it was set.
    let are_timers_good = timers.came <= timers.set;
    good &= are_timers_good;
    println!(
        "TIMERS {} before_their_time={} set={} late_on_average_ns={} turns_given_more={} {}",
        timers.came,
        timers.early,
        timers.set,
        apic::to_ns(timers.late) / timers.in_time.max(1),
        tasks::turns_given_more(),
        if are_timers_good {
            "ok"
        } else {
            "NOT_EXPECTED"
        }
    );
    println!(
        "KERNEL_END good={good} messages={} most_timers_of_a_cpu={} most_times_passed_in_a_row={} \
         interrupts_nobody_asked_for={}",
        apic::sent_count(),
        apic::most_timers(),
        apic::most_too_late(),
        apic::nobody_asked_count()
    );
    // A run that is made for a report does not get here.
    report::finish(if good {
        machine::SUCCESS
    } else {
        machine::FAILURE
    })
}

/// The runs that end in a report, if this is one.
fn on_purpose(info: &BootInfo) {
    let last = wake::there() - 1;
    let all: [usize; cpu::MOST] = core::array::from_fn(|number| number);
    let all = &all[..wake::there()];
    let behind = info.kernel_virt_base + info.kernel_size;
    let fault = |_| {
        // SAFETY: not sound, and meant to be: nothing is mapped behind the image, and the report of
        // the page fault is what this run is for.
        unsafe { (behind as *const u8).read_volatile() };
    };
    if cfg!(feature = "page-fault") {
        report::expect(exceptions::PAGE_FAULT, behind..behind + 1, 1);
        run::on(&[last], "page_fault", 1_000_000, &fault);
    }
    if cfg!(feature = "overflow") {
        let stack = stacks::Stack::Cpu(last, stacks::Kind::Main);
        report::expect(exceptions::DOUBLE_FAULT, stack.guard(), 1);
        run::on(&[last], "overflow", 1_000_000, &|_| {
            stacks::fill(0);
        });
    }
    if cfg!(feature = "reports") {
        // Not all: the machine underneath can take a CPU away, and the first report stops it before its
        // page fault. With two CPUs that would still be a false alarm.
        report::expect(exceptions::PAGE_FAULT, behind..behind + 1, all.len().min(2));
        run::on(all, "reports", 1_000_000, &fault);
    }
    if cfg!(feature = "too-long") {
        // All others are back.
        report::expect(report::TOO_LONG, last as u64..last as u64 + 1, 1);
        run::on(all, "too_long", 200_000, &|place| {
            // The last one waits for something that never comes.
            if place == last {
                loop {
                    core::hint::spin_loop();
                }
            }
        });
    }
    if cfg!(feature = "task-overflow") {
        // On another CPU than the one it began on.
        const OVERFLOWS: usize = 3;
        assert!(wake::there() > 1, "a run for two CPUs or more");
        let stack = stacks::Stack::Task(OVERFLOWS);
        report::expect(exceptions::DOUBLE_FAULT, stack.guard(), 1);
        with_tasks::<OneQueue>("task_overflow", &|task| {
            let began_on = cpu::this().number();
            loop {
                tasks::give_up::<OneQueue>();
                let now_on = cpu::this().number();
                if task == OVERFLOWS && now_on != began_on {
                    println!("OVERFLOWS task={task} began_on={began_on} now_on={now_on}");
                    stacks::fill(0);
                }
            }
        });
    }
    if cfg!(feature = "task-too-long") {
        // No CPU is back, and each has a timer that says so.
        report::expect(report::TOO_LONG, 0..1, 1);
        with_tasks::<OneQueue>("task_too_long", &|task| match task {
            3 => loop {
                core::hint::spin_loop();
            },
            5 => tasks::sleep::<OneQueue>(),
            _ => tasks::give_up::<OneQueue>(),
        });
    }
    if cfg!(feature = "circle") {
        // Each of two CPUs has taken the task that the other one still has to leave. Both wait with interrupts
        // off, so only a third one can say that.
        assert!(wake::there() > 2, "a run for three CPUs or more");
        report::expect(report::TOO_LONG, 0..1, 1);
        tasks::on::<WaitedForInTwoSteps>(
            wake::there(),
            2,
            "circle",
            500_000,
            tasks::NO_END,
            &|_| loop {
                tasks::give_up::<WaitedForInTwoSteps>();
            },
        );
    }
    if cfg!(feature = "timer-too-late") {
        assert!(cpu::is_emulated(), "a run without KVM");
        let limit = Limit::SetTooLate as u64;
        report::expect(report::LIMIT, limit..limit + 1, 1);
        apic::handle_timer(set_too_late);
        run::on(&[last], "timer_too_late", 1_000_000, &|_| {
            apic::set_timer(cpu::now());
            loop {
                core::hint::spin_loop();
            }
        });
    }
    if cfg!(feature = "timer-too-often") {
        assert!(cpu::is_emulated(), "a run without KVM");
        let limit = Limit::TooOften as u64;
        report::expect(report::LIMIT, limit..limit + 1, 1);
        // The timer itself does not get that far without KVM: with the shortest times that it can be set
        // to, 5 seconds were not enough. So the instruction calls the handler.
        run::on(&[last], "timer_too_often", 1_000_000, &|_| {
            loop {
                // SAFETY: the vector has a gate, and its handler ends an interrupt that is not there,
                // which does nothing.
                unsafe { asm!("int {}", const apic::TIMER) };
            }
        });
    }
    if cfg!(feature = "rates") {
        assert!(cpu::is_emulated(), "a run without KVM");
        let limit = Limit::Rates as u64;
        report::expect(report::LIMIT, limit..limit + 1, 1);
        // No measurement is known that close.
        apic::measure(0);
    }
    if cfg!(feature = "all-wait") {
        report::expect(report::ALL_WAIT, 2..3, 1);
        with_tasks::<Watched<OneQueue>>("all_wait", &|task| {
            // Each of the two waits before it does what the other one waits for.
            if let 3 | 5 = task {
                tasks::sleep::<Watched<OneQueue>>();
                tasks::wake::<Watched<OneQueue>>(8 - task);
            }
        });
    }
}

/// A handler with a mistake: the time it sets has always passed.
extern "C" fn set_too_late(rip: u64) {
    if let Some((now, _)) = apic::timer_came(rip) {
        apic::set_timer(now);
    }
}

fn with_tasks<W: Sharing>(name: &'static str, work: &(dyn Fn(usize) + Sync)) {
    tasks::on::<W>(
        wake::there(),
        tasks::TASKS,
        name,
        500_000,
        tasks::NO_END,
        work,
    );
}
