// SPDX-License-Identifier: GPL-2.0-or-later
//! Going from one stack to another.

use core::arch::naked_asm;

use crate::stacks::Stack;

/// `rbx`, `rbp`, `r12` to `r15`: what a call preserves, and so all that has to be kept for code that
/// calls `switch`. An interrupt that calls it has saved the others on the same stack before. Interrupts
/// are off on both sides, and the direction flag is clear.
const PRESERVED: usize = 6;

/// Writes the stack pointer to `save` and goes on where another call of this function had written
/// `load`. Returns when somebody passes what `save` holds now: perhaps on another CPU, and only after
/// this one has said that it has left the stack.
///
/// # Safety
/// `load` comes from `save` of an earlier call or from `first`, is used once, and no CPU is on that
/// stack any more. Interrupts are off.
#[unsafe(naked)]
pub unsafe extern "C" fn switch(save: *mut u64, load: u64) {
    naked_asm!(
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "ret",
    )
}

/// Fills the top of a stack so that the first `switch` to it returns into `entry`.
///
/// # Safety
/// Nobody uses the stack.
pub unsafe fn first(stack: Stack, entry: extern "C" fn() -> !) -> u64 {
    let mut words = [0; PRESERVED + 2];
    // Above it stays one word of 0, where a function looks for its return address. With it the
    // stack is aligned as after a call.
    words[PRESERVED] = entry as usize as u64;
    let start = stack.top() - size_of_val(&words) as u64;
    // SAFETY: the words lie inside the stack, and the caller answers for the rest.
    unsafe { (start as *mut [u64; PRESERVED + 2]).write(words) };
    start
}
