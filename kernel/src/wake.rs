// SPDX-License-Identifier: GPL-2.0-or-later
//! One message starts all other CPUs. Each counts itself, sets itself up, and then halts until it is
//! called.

use core::arch::global_asm;
use core::mem::offset_of;
use core::slice;
use core::sync::atomic::{
    AtomicU32, AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed},
};

use crate::boot_info::BootInfo;
use crate::cpu::{self, CPUS, MOST, Wait};
use crate::memory::{self, LARGE, PAGE, PRESENT, WRITABLE};
use crate::stacks::{STACKS, STRIDE};
use crate::{apic, exceptions, run, segments};

/// Offsets in the first of the low pages. The code is at the beginning.
const START: usize = 2048;
const SEGMENTS: usize = 3072;
/// The code with its data and segments, and three page tables.
const LOW_PAGES: u64 = 4;
/// From here on up to 1 MiB the number of a page does not work in the message: MP specification 1.4,
/// B.4.2.
const LOW_END: u64 = 0xa_0000;

/// What the others need before they have 64 bits, in the first low page.
#[repr(C)]
struct Start {
    arrived: AtomicU32,
    low_cr3: u32,
    cr0: u32,
    cr4: u32,
    cr3: u64,
    entry: u64,
    jump32: u32,
    jump32_segment: u16,
    unused: u16,
    jump64: u32,
    jump64_segment: u16,
    segments_limit: u16,
    segments_base: u32,
}

/// How many have got their number, and how many of them were too many.
static NUMBERS: AtomicU32 = AtomicU32::new(1);
/// How many have set themselves up and said so, the first one too.
static THERE: AtomicU32 = AtomicU32::new(1);

global_asm!(
    r#"
    .pushsection .rodata.others, "a", @progbits
    .balign 16
others_code:
    /* 16 bits, and cs is the address of the low page / 16. */
    .code16
    cli
    cld
    mov ax, cs
    mov ds, ax
    /* After INIT the caches are off, and a locked access would then stop the bus. */
    mov eax, cr0
    and eax, 0x9fffffff
    mov cr0, eax
    /* Before anything else can go wrong: who is counted here and does not get its number is lost. */
    lock inc dword ptr [{start} + {arrived}]
    xor ebx, ebx
    mov bx, cs
    shl ebx, 4
    lgdt [{start} + {segments}]
    mov eax, cr0
    or eax, 1
    mov cr0, eax
    jmp fword ptr [{start} + {jump32}]
    .code32
others_code_32:
    mov eax, 0x10
    mov ds, eax
    mov es, eax
    mov ss, eax
    mov eax, [ebx + {start} + {cr4}]
    mov cr4, eax
    mov eax, [ebx + {start} + {low_cr3}]
    mov cr3, eax
    mov ecx, 0xc0000080
    rdmsr
    /* In EFER: 64 bits, and pages that are not executable. */
    or eax, 0x900
    wrmsr
    /* That of the first CPU. */
    mov eax, [ebx + {start} + {cr0}]
    mov cr0, eax
    jmp fword ptr [ebx + {start} + {jump64}]
    .code64
others_code_64:
    /* The upper half of a register is not defined after the change to 64 bits. */
    mov ebx, ebx
    mov rax, [rbx + {start} + {entry}]
    jmp rax
others_code_end:
    .popsection

    /* In the image, still with the tables in the low pages. */
    .pushsection .text.others_entry, "ax", @progbits
others_entry:
    mov rax, [rbx + {start} + {cr3}]
    mov cr3, rax
    mov edi, 1
    lock xadd [rip + {numbers}], edi
    cmp edi, {most}
    jae 2f
    lea eax, [rdi + 1]
    imul rax, rax, {stride}
    lea rsp, [rip + {stacks}]
    add rsp, rax
    xor ebp, ebp
    call {main}
2:
    cli
    hlt
    jmp 2b
    .popsection
    "#,
    start = const START,
    arrived = const offset_of!(Start, arrived),
    low_cr3 = const offset_of!(Start, low_cr3),
    cr0 = const offset_of!(Start, cr0),
    cr4 = const offset_of!(Start, cr4),
    cr3 = const offset_of!(Start, cr3),
    entry = const offset_of!(Start, entry),
    jump32 = const offset_of!(Start, jump32),
    jump64 = const offset_of!(Start, jump64),
    segments = const offset_of!(Start, segments_limit),
    numbers = sym NUMBERS,
    most = const MOST,
    stride = const STRIDE,
    stacks = sym STACKS,
    main = sym other,
);

unsafe extern "C" {
    static others_code: u8;
    static others_code_32: u8;
    static others_code_64: u8;
    static others_code_end: u8;
    static others_entry: u8;
}

/// Of the CPUs the one that slept least for 1 ms. In 183 boots that was 1.8 ms at most, with one sleep for each
/// CPU. With a timer that runs at the wrong rate by a factor of 3.8 it was 3.5 ms at least.
const MOST_SLEPT_US: u64 = 2500;

/// How many CPUs have set themselves up. They have the numbers from 0 on.
pub fn there() -> usize {
    THERE.load(Acquire) as usize
}

/// Every other CPU gets here from its first instruction, on its own stack.
extern "C" fn other(number: u32) -> ! {
    segments::start(number as usize);
    cpu::start(number as usize);
    exceptions::load();
    apic::start_own();
    try_timer();
    // The numbers are given in the order in which they came, and this may be another one. `there`
    // must not say more than what has been set up, so each waits for those before it.
    while THERE
        .compare_exchange_weak(number, number + 1, AcqRel, Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
    run::wait_for_calls()
}

/// A wrong divider makes it a factor of 2 or more. The CPU can be stopped between the two readings of a pair,
/// so this is far above what that makes in 1 ms.
const MOST_RATIO_OFF: u64 = 50_000;

/// Sleeps for 1 ms by the timer of this CPU, and notes how long it was. Notes also how far its two counters are
/// from the ratio of the first CPU.
pub fn try_timer() {
    let own = cpu::this();
    own.waits(Wait::Timer, 0);
    let mut least = u64::MAX;
    for _ in 0..3 {
        let begin = cpu::now();
        own.timer_came.store(0, Relaxed);
        apic::set_timer(begin + apic::from_us(1000));
        cpu::sleep_until(|| own.timer_came.load(Relaxed) != 0);
        least = least.min(own.timer_came.load(Relaxed) - begin);
    }
    own.slept.store(least, Relaxed);
    own.ratio_off.store(apic::ratio_off(), Relaxed);
    own.waits(Wait::Nothing, 0);
}

pub struct Woken {
    /// Have begun in the low page, the first CPU not counted.
    pub arrived: usize,
    /// Have asked for a number.
    pub numbered: usize,
    /// From INIT until the last one was there.
    pub last_us: u64,
}

/// Starts all others, and waits until none has come for a while. There is no list to compare with: who
/// started the machine knows how many it has.
pub fn all(info: &BootInfo) -> Woken {
    let low = memory::low_pages(info, LOW_PAGES, LOW_END).expect("no memory below 1 MiB");
    // SAFETY: the pages are Usable, and the kernel uses none of them for anything else.
    let start = unsafe { prepare(low) };

    let begin = cpu::now();
    apic::init_all_others();
    wait_us(10_000);
    apic::start_all_others(low / PAGE);
    wait_us(200);
    apic::start_all_others(low / PAGE);

    // Without KVM the CPUs share few real ones, and their first instructions are translated.
    let quiet = apic::from_us(if cpu::is_emulated() { 500_000 } else { 100_000 });
    let mut last = cpu::now();
    let mut seen = [0; 3];
    let mut last_there = begin;
    loop {
        let now = cpu::now();
        let counts = [
            start.arrived.load(Acquire),
            NUMBERS.load(Acquire),
            THERE.load(Acquire),
        ];
        if counts[2] != seen[2] {
            last_there = now;
        }
        if counts != seen {
            seen = counts;
            last = now;
        }
        if now.saturating_sub(last) > quiet {
            break;
        }
        core::hint::spin_loop();
    }
    Woken {
        arrived: seen[0] as usize,
        numbered: seen[1] as usize - 1,
        last_us: apic::to_us(last_there.saturating_sub(begin)),
    }
}

/// # Safety
/// The pages from `low` on are in the direct map and nobody uses them.
unsafe fn prepare(low: u64) -> &'static Start {
    // SAFETY: the caller answers for the pages.
    let [first, top, upper, middle] =
        [0, 1, 2, 3].map(|page| unsafe { memory::words(low + page * PAGE) });
    for word in [first, top, upper, middle].into_iter().flatten() {
        word.store(0, Relaxed);
    }
    let code = &raw const others_code;
    let offset = |place: *const u8| place as usize - code as usize;
    let length = offset(&raw const others_code_end);
    assert!(length <= START, "the first code has {length} bytes");
    // SAFETY: the code lies between the two names.
    let code = unsafe { slice::from_raw_parts(code, length) };
    for (word, bytes) in first.iter().zip(code.chunks(8)) {
        let mut whole = [0; 8];
        whole[..bytes.len()].copy_from_slice(bytes);
        word.store(u64::from_le_bytes(whole), Relaxed);
    }

    // The lowest 2 MiB where they are, and the upper half of this CPU. The tables in use may lie above
    // 4 GiB, where cr3 cannot point to before the CPU has 64 bits.
    // SAFETY: the highest table in use.
    let own = unsafe { memory::words(cpu::cr3()) };
    for (entry, own) in top.iter().zip(own).skip(256) {
        entry.store(own.load(Relaxed), Relaxed);
    }
    top[0].store((low + 2 * PAGE) | PRESENT | WRITABLE, Relaxed);
    upper[0].store((low + 3 * PAGE) | PRESENT | WRITABLE, Relaxed);
    middle[0].store(PRESENT | WRITABLE | LARGE, Relaxed);

    let segments: &[AtomicU64] = &first[SEGMENTS / 8..];
    segments[1].store(0x00af_9b00_0000_ffff, Relaxed); // 64 bits
    segments[2].store(0x00cf_9300_0000_ffff, Relaxed);
    segments[3].store(0x00cf_9b00_0000_ffff, Relaxed); // 32 bits

    let place = first[START / 8].as_ptr().cast::<Start>();
    // SAFETY: aligned, inside the page, and not used in another way before or after this. The other
    // CPUs read it when they get the message, which waits for this.
    unsafe {
        place.write(Start {
            arrived: AtomicU32::new(0),
            low_cr3: (low + PAGE) as u32,
            cr0: cpu::cr0() as u32,
            cr4: cpu::cr4() as u32,
            cr3: cpu::cr3(),
            entry: &raw const others_entry as u64,
            jump32: (low as usize + offset(&raw const others_code_32)) as u32,
            jump32_segment: 0x18,
            unused: 0,
            jump64: (low as usize + offset(&raw const others_code_64)) as u32,
            jump64_segment: 0x08,
            segments_limit: 4 * 8 - 1,
            segments_base: (low as usize + SEGMENTS) as u32,
        });
        &*place
    }
}

fn wait_us(microseconds: u64) {
    let begin = cpu::now();
    let steps = apic::from_us(microseconds);
    while cpu::now().saturating_sub(begin) < steps {
        core::hint::spin_loop();
    }
}

/// Prints what each has said about itself. Returns whether all are as they have to be.
pub fn print(woken: &Woken) -> bool {
    let first = CPUS[0].state();
    println!("STATE {first:x?}");
    // Those that are too many are counted and stopped.
    let mut good = woken.arrived == woken.numbered && there() == (woken.arrived + 1).min(MOST);
    for cpu in &CPUS[..there()] {
        let same = cpu.state() == first;
        // It cannot come too early.
        let slept = apic::to_us(cpu.slept.load(Relaxed));
        let ratio_off = cpu.ratio_off.load(Relaxed);
        good &= same && slept >= 999 && ratio_off < MOST_RATIO_OFF;
        println!(
            "CPU {} id={} same_state={same} slept_us={slept} ratio_off_in_millionths={ratio_off}",
            cpu.number(),
            cpu.id.load(Relaxed),
        );
        if !same {
            println!("OTHER_STATE {:x?}", cpu.state());
        }
    }
    // How late it comes is a matter of the machine underneath. But not for all of them, each time.
    let slept = CPUS[..there()].iter().map(|cpu| cpu.slept.load(Relaxed));
    let least = apic::to_us(slept.min().unwrap_or(u64::MAX));
    good &= least < MOST_SLEPT_US;
    println!(
        "CPUS {} arrived={} numbered={} last_us={} least_slept_us={least} {}",
        there(),
        woken.arrived + 1,
        woken.numbered + 1,
        woken.last_us,
        if good { "ok" } else { "NOT_EXPECTED" },
    );
    good
}

/// Whether nobody has come since then.
pub fn nobody_came_late(woken: &Woken) -> bool {
    NUMBERS.load(Acquire) as usize == woken.numbered + 1
}

const _: () = {
    assert!(size_of::<Start>() <= SEGMENTS - START);
    // An access of 4 bytes with `lock`, which must not lie across two lines of the cache.
    assert!((START + offset_of!(Start, arrived)).is_multiple_of(4));
};
