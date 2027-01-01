// SPDX-License-Identifier: GPL-2.0-or-later
//! Pages below 1 MiB, and the page tables of the loader, which stay in use.

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::boot_info::BootInfo;
use crate::cpu;

pub const PAGE: u64 = 4096;

pub const PRESENT: u64 = 1 << 0;
pub const WRITABLE: u64 = 1 << 1;
pub const LARGE: u64 = 1 << 7;
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

/// Added to a physical address: where the direct map has it.
static DIRECT: AtomicU64 = AtomicU64::new(0);

pub fn start(info: &BootInfo) {
    DIRECT.store(info.hhdm_offset, Relaxed);
}

/// Physical address of so many pages in one piece below `limit`, but not of page 0. By the map of the
/// loader: docs/boot-info.md v0.1 of uefi-elf-loader, section 3.
pub fn low_pages(info: &BootInfo, count: u64, limit: u64) -> Option<u64> {
    const USABLE: u64 = 1;
    (0..info.memmap_count).find_map(|number| {
        let entry = info.memmap_addr + info.hhdm_offset + number * info.memmap_stride;
        // SAFETY: the loader has put so many entries there, each of three aligned words, in memory that
        // the direct map has, and nothing writes to them.
        let [base, length, kind] = unsafe { *(entry as *const [u64; 3]) };
        let start = base.max(PAGE);
        let end = (base + length).min(limit);
        // The upper half of the third word is reserved.
        (kind as u32 as u64 == USABLE && start + count * PAGE <= end).then_some(start)
    })
}

/// A page as a table, or as words.
///
/// # Safety
/// The page is in the direct map, and nobody has a reference to it that says it does not change.
pub unsafe fn words(physical: u64) -> &'static [AtomicU64; 512] {
    let address = (physical & ADDRESS) + DIRECT.load(Relaxed);
    // SAFETY: aligned, and the caller answers for the rest.
    unsafe { &*(address as *const [AtomicU64; 512]) }
}

/// Takes a page of the image out of the tables. Only this CPU forgets what it knew of it, so the others
/// must not have used the tables yet.
///
/// # Safety
/// Nobody uses the page.
pub unsafe fn unmap(address: u64) {
    let mut table = cpu::cr3();
    for level in (0..4).rev() {
        // SAFETY: a table in use. They all lie in memory that the direct map has.
        let entry = &unsafe { words(table) }[(address >> (12 + 9 * level)) as usize % 512];
        let value = entry.load(Relaxed);
        assert!(value & PRESENT != 0, "{address:#x} is not mapped");
        if level == 0 {
            entry.store(0, Relaxed);
        } else {
            assert!(value & LARGE == 0, "{address:#x} is in a large page");
        }
        table = value;
    }
    // SAFETY: the caller answers for what is not there any more.
    unsafe {
        core::arch::asm!("invlpg [{}]", in(reg) address, options(nostack, preserves_flags));
    }
}
