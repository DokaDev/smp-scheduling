// SPDX-License-Identifier: GPL-2.0-or-later
//! The interrupt table, the same for all CPUs. An exception ends the machine with a report.

use core::arch::{asm, global_asm};
use core::fmt::Write;
use core::ptr::null_mut;
use core::sync::atomic::{
    AtomicPtr, AtomicU64,
    Ordering::{Relaxed, Release},
};

use crate::cpu::{self, REPORTS};
use crate::report;
use crate::segments::{self, Table};
use crate::stacks::{Around, Stack};

/// Of the exceptions.
const COUNT: usize = 32;
const DEBUG: u64 = 1;
const NMI: u64 = 2;
pub const DOUBLE_FAULT: u64 = 8;
const MACHINE_CHECK: u64 = 18;
pub const PAGE_FAULT: u64 = 14;

/// Two words for each vector. One without a gate ends in a general protection fault, and the error
/// code has the vector from bit 3 on. Aligned, so that no gate lies across two lines of the cache.
///
/// All are written before the other CPUs start, and never again: a CPU may read a gate in parts.
#[repr(align(16))]
struct Gates([AtomicU64; 256 * 2]);
static GATES: Gates = Gates([const { AtomicU64::new(0) }; 256 * 2]);

const NAMES: [&str; COUNT] = [
    "DE", "DB", "NMI", "BP", "OF", "BR", "UD", "NM", "DF", "9", "TS", "NP", "SS", "GP", "PF", "15",
    "MF", "AC", "MC", "XM", "VE", "CP", "22", "23", "24", "25", "26", "27", "HV", "VC", "SX", "31",
];

const REGISTERS: [&str; 15] = [
    "r15", "r14", "r13", "r12", "r11", "r10", "r9", "r8", "rdi", "rsi", "rbp", "rbx", "rdx", "rcx",
    "rax",
];

/// What lies on the stack when `exception` is called, the same for all.
#[repr(C)]
struct Frame {
    /// In the order of `REGISTERS`.
    registers: [u64; 15],
    vector: u64,
    /// 0 for the exceptions without one.
    error_code: u64,
    /// Undefined for a double fault.
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}

// The CPU pushes ss, rsp, rflags, cs, rip, and an error code for some exceptions. The entries push
// a 0 for the others, then the number. Every entry has 16 bytes. The CPU aligns the stack to 16
// before it pushes, and 22 words later it is aligned again, as a call needs it.
//
// The report counts as begun from the first instruction after that on, and `is_before_count` knows the
// ones before: an NMI that is to stop this CPU then lets it finish.
global_asm!(
    r#"
    .pushsection .text.exception_entries, "ax", @progbits
    .balign 16
.global exception_entries
exception_entries:
    .irp vector, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    .balign 16
    .if ({with_error_code} >> \vector) & 1 == 0
    push 0
    .endif
    push \vector
    jmp 2f
    .endr
    .balign 16
2:
    inc dword ptr gs:[{reports}]
.global exception_counted
exception_counted:
    push rax
    push rcx
    push rdx
    push rbx
    push rbp
    push rsi
    push rdi
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    mov rdi, rsp
    mov rsi, cr2
    cld
    call {exception}
    ud2
    .popsection
    "#,
    // 8, 10 to 14, 17, 21, 29, 30.
    with_error_code = const 0x6022_7d00_u32,
    reports = const REPORTS,
    exception = sym exception,
);

unsafe extern "C" {
    static exception_entries: u8;
    static exception_counted: u8;
}

/// Whether an exception has come at this place, but does not count as a report yet.
pub fn is_before_count(rip: u64) -> bool {
    (&raw const exception_entries as u64..&raw const exception_counted as u64).contains(&rip)
}

/// An entry for an interrupt. `handler` gets the address of the instruction that would have been next and
/// the stack pointer there, and runs with interrupts off on the stack of what it interrupts, unless the
/// gate names another one.
macro_rules! interrupt_entry {
    ($entry:ident, $handler:path) => {
        #[unsafe(naked)]
        extern "C" fn $entry() {
            // 5 words from the CPU and 9 from here: aligned to 16, as a call needs it.
            core::arch::naked_asm!(
                "push rax",
                "push rcx",
                "push rdx",
                "push rsi",
                "push rdi",
                "push r8",
                "push r9",
                "push r10",
                "push r11",
                "mov rdi, [rsp + 72]",
                "mov rsi, [rsp + 96]",
                "cld",
                "call {}",
                "pop r11",
                "pop r10",
                "pop r9",
                "pop r8",
                "pop rdi",
                "pop rsi",
                "pop rdx",
                "pop rcx",
                "pop rax",
                "iretq",
                sym $handler,
            )
        }
    };
}

pub(crate) use interrupt_entry;

interrupt_entry!(nmi_entry, report::nmi);

/// What the CPU pushes for an exception without an error code.
#[repr(C)]
pub struct Interrupted {
    pub rip: u64,
    cs: u64,
    pub rflags: u64,
    rsp: u64,
    ss: u64,
}

/// What a debug exception calls, a `DebugHandler`, or null: then it ends in a report as the others do.
static HANDLES_DEBUG: AtomicPtr<()> = AtomicPtr::new(null_mut());
type DebugHandler = extern "C" fn(&mut Interrupted);

/// Called while no CPU traps.
pub fn handle_debug(handler: Option<DebugHandler>) {
    let handler = handler.map_or(null_mut(), |handler| handler as *mut ());
    HANDLES_DEBUG.store(handler, Release);
}

/// 5 and 9 words: the stack is aligned for the call.
#[unsafe(naked)]
extern "C" fn debug_entry() {
    core::arch::naked_asm!(
        "push rax",
        "mov rax, [rip + {handler}]",
        "test rax, rax",
        "jz 2f",
        "push rcx", "push rdx", "push rsi", "push rdi",
        "push r8", "push r9", "push r10", "push r11",
        "cld",
        "lea rdi, [rsp + 9 * 8]",
        "call rax",
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rax",
        "iretq",
        "2:",
        "pop rax",
        "jmp exception_entries + {vector} * 16",
        handler = sym HANDLES_DEBUG,
        vector = const DEBUG,
    )
}

/// Fills the table. Before the other CPUs start.
pub fn start() {
    for vector in 0..COUNT as u64 {
        let stack = match vector {
            DOUBLE_FAULT | MACHINE_CHECK => segments::DOUBLE_FAULT_STACK,
            _ => 0,
        };
        set_gate(vector, exception_entry(vector), stack);
    }
    set_gate(NMI, nmi_entry as *const () as u64, segments::NMI_STACK);
    set_handler(DEBUG, debug_entry);
    load();
}

/// Of the CPU that runs this.
pub fn load() {
    let table = Table::new(&GATES.0);
    // SAFETY: the table is static and all gates lead to entries that are there.
    unsafe {
        asm!("lidt [{}]", in(reg) &table, options(readonly, nostack, preserves_flags));
    }
}

fn exception_entry(vector: u64) -> u64 {
    &raw const exception_entries as u64 + vector * 16
}

/// `entry` is one of `interrupt_entry`, or ends with `iretq` in another way. Before the other CPUs start.
pub fn set_handler(vector: u64, entry: extern "C" fn()) {
    set_gate(vector, entry as *const () as u64, 0);
}

/// `stack` is a number of a stack in the task state segment, or 0 to stay on the current one.
fn set_gate(vector: u64, entry: u64, stack: u8) {
    // An interrupt gate, present: interrupts stay off in the handler.
    let low = entry & 0xffff
        | u64::from(segments::CODE) << 16
        | u64::from(stack) << 32
        | 0x8e << 40
        | (entry >> 16 & 0xffff) << 48;
    let gate = vector as usize * 2;
    GATES.0[gate].store(low, Relaxed);
    GATES.0[gate + 1].store(entry >> 32, Relaxed);
}

extern "C" fn exception(frame: &Frame, cr2: u64) -> ! {
    let own = cpu::this();
    let expected = report::is_expected(frame.vector, cr2);
    report::end_counted(|text| {
        writeln!(
            text,
            "EXCEPTION cpu={} runs={} vector={} name={} error={:#x} cr2={cr2:#x} rip={:#x} rsp={:#x} \
             stack={}",
            own.number(),
            own.tasks.running(),
            frame.vector,
            NAMES[frame.vector as usize],
            frame.error_code,
            frame.rip,
            frame.rsp,
            Around(frame.rsp),
        )?;
        write!(
            text,
            "REGISTERS cs={:#x} ss={:#x} rflags={:#x}",
            frame.cs, frame.ss, frame.rflags
        )?;
        for (name, value) in REGISTERS.iter().zip(frame.registers).rev() {
            write!(text, " {name}={value:#x}")?;
        }
        writeln!(text)?;
        if let Some(stack) = Stack::all().find(|stack| stack.guard().contains(&cr2)) {
            writeln!(text, "STACK_OVERFLOW stack={stack}")?;
        }
        writeln!(
            text,
            "EXCEPTION_END cpu={} expected={expected}",
            own.number()
        )?;
        // Last, so that a report that is not whole does not count as expected.
        own.expected.store(expected, Relaxed);
        Ok(())
    })
}
