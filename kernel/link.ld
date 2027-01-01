/* SPDX-License-Identifier: GPL-2.0-or-later */
/* One segment for each set of permissions. The loader takes 16 and the CPUs have more stacks than that,
   so the page below each stack is part of the image, and stacks.rs takes it out of the page tables. */
ENTRY(_start)

PHDRS
{
    text PT_LOAD FLAGS(5);
    rodata PT_LOAD FLAGS(4);
    data PT_LOAD FLAGS(6);
}

SECTIONS
{
    . = 0xffffffff80000000;
    .text : { *(.text .text.*) } :text
    . = ALIGN(4096);
    .rodata : { *(.rodata .rodata.*) } :rodata
    . = ALIGN(4096);
    .data : { *(.data .data.*) *(.got .got.*) } :data
    .bss : { *(.bss .bss.*) } :data

    /DISCARD/ : { *(.eh_frame .eh_frame_hdr) }
}
