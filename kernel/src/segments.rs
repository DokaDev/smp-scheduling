// SPDX-License-Identifier: GPL-2.0-or-later
//! A segment table and a task state segment for each CPU. In 64-bit mode the latter is only a list of
//! stacks that a gate of the interrupt table can name.

use core::arch::asm;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use crate::cpu::MOST;
use crate::stacks::{Kind, Stack};

pub const CODE: u16 = 0x08;
const DATA: u16 = 0x10;
const TASK: u16 = 0x18;

/// Numbers of the stacks in the task state segment.
pub const DOUBLE_FAULT_STACK: u8 = 1;
pub const NMI_STACK: u8 = 2;

#[repr(align(128))]
struct Own {
    /// The task state segment takes two places.
    segments: [AtomicU64; 5],
    /// 104 bytes. In 32-bit words, because its 64-bit fields are not aligned.
    task_state: [AtomicU32; 26],
}

static OWN: [Own; MOST] = [const {
    Own {
        segments: [
            AtomicU64::new(0),
            AtomicU64::new(0x00af_9b00_0000_ffff),
            AtomicU64::new(0x00cf_9300_0000_ffff),
            AtomicU64::new(0),
            AtomicU64::new(0),
        ],
        task_state: [const { AtomicU32::new(0) }; 26],
    }
}; MOST];

/// The operand of `lgdt` and `lidt`.
#[repr(C, packed)]
pub struct Table {
    limit: u16,
    address: u64,
}

impl Table {
    pub fn new<const LEN: usize>(entries: &'static [AtomicU64; LEN]) -> Table {
        Table {
            limit: size_of_val(entries) as u16 - 1,
            address: entries.as_ptr() as u64,
        }
    }
}

/// Of the CPU that runs this, which gets the number. The base of `gs` is 0 after it.
pub fn start(cpu: usize) {
    let own = &OWN[cpu];
    for (number, kind) in [
        (DOUBLE_FAULT_STACK, Kind::DoubleFault),
        (NMI_STACK, Kind::Nmi),
    ] {
        let top = Stack::Cpu(cpu, kind).top();
        // The list starts at offset 0x24 with number 1.
        let word = 0x24 / 4 + usize::from(number - 1) * 2;
        own.task_state[word].store(top as u32, Relaxed);
        own.task_state[word + 1].store((top >> 32) as u32, Relaxed);
    }
    // There is no table of allowed ports: it would start behind the end of the segment.
    let size = size_of_val(&own.task_state) as u32;
    own.task_state[25].store(size << 16, Relaxed);

    let base = own.task_state.as_ptr() as u64;
    // Present, type 9: a task state segment that is not in use yet.
    let low =
        u64::from(size - 1) | (base & 0xff_ffff) << 16 | 0x89 << 40 | (base >> 24 & 0xff) << 56;
    own.segments[3].store(low, Relaxed);
    own.segments[4].store(base >> 32, Relaxed);

    let table = Table::new(&own.segments);
    // SAFETY: code and data have the numbers and the meaning they had before, all tables are static,
    // and `retfq` takes the two values pushed before it.
    unsafe {
        asm!(
            "lgdt [{table}]",
            "push {code}",
            "lea {next}, [rip + 2f]",
            "push {next}",
            "retfq",
            "2:",
            "mov ss, {data:e}",
            "mov ds, {none:e}",
            "mov es, {none:e}",
            "mov fs, {none:e}",
            "mov gs, {none:e}",
            "lldt {none:x}",
            "ltr {task:x}",
            table = in(reg) &table,
            code = const CODE,
            next = out(reg) _,
            data = in(reg) u32::from(DATA),
            none = in(reg) 0_u32,
            task = in(reg) u32::from(TASK),
        );
    }
}
