<!-- SPDX-License-Identifier: GPL-2.0-or-later -->
# Clocks: the counters of several CPUs in a virtual machine

Read in source, retrieved 2027-01-01. Only [the last section](#tried) was tried on a machine.

| Short | Source |
|---|---|
| v6.12, and links that name nothing else | [Linux v6.12](https://github.com/torvalds/linux/tree/adc218676eef25575469234709c2d87185ca223a) |
| newest | [Linux](https://github.com/torvalds/linux/tree/a79543c10b2022bbe6bc557a4c2f945f3b959e9e), commit of 2026-12-24 |
| other kernels | the commits named in [existing-kernels.md](existing-kernels.md) |

"Conclusion:" marks what is not a statement of a source. The **counter** is the time stamp counter, read with `RDTSC`. The **host** is the kernel with KVM, the **guest** the kernel in its virtual machine. The guest reads the counter of the host plus an offset that KVM sets for each CPU of the guest.

**Not looked up:** what the manuals of Intel and AMD say about the counter, and hosts other than KVM.

## When a host does not trust its counter

| Question | Answer | Source |
|---|---|---|
| How is that noted? | By one mark for the whole kernel. Nothing takes it back | [tsc.c L1205-L1218](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kernel/tsc.c#L1205-L1218) |
| When is the mark set at start? | If the CPU does not say that the rate is constant, is not by Intel, and there is more than one package. Or if the comparison of two CPUs sees one step back | [tsc.c L1270-L1296](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kernel/tsc.c#L1270-L1296), [tsc_sync.c L388-L405](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kernel/tsc_sync.c#L388-L405) |
| And later? | If another clock contradicts it, if it can stop while a CPU sleeps deeply, if KVM sees it go back | [tsc.c L1135-L1145](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kernel/tsc.c#L1135-L1145), [processor_idle.c L185-L205](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/drivers/acpi/processor_idle.c#L185-L205), [x86.c L5015-L5019](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L5015-L5019) |
| What if the host is a guest itself? | The same code. Conclusion: it is enough that its virtual machine shows several packages, a CPU not by Intel, and not the bit for the constant rate | the same, [amd.c L545-L552](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kernel/cpu/amd.c#L545-L552) |
| What does KVM promise then? | "guest TSC will not be reliable". All CPUs are brought up to real time, but it "cannot guarantee that they stay in perfect synchronization" | [x86.c L12233-L12235](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L12233-L12235), [L12629-L12632](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L12629-L12632) |

With a trusted counter the CPUs of a guest get the same offset when they are made ([x86.c L2770-L2780](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L2770-L2780)), and it is not touched when one of them gets another real CPU.

## What KVM does then

1. At each exit of the guest the value of its counter is noted ([x86.c L11028](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L11028)).
2. Each time the thread of a guest's CPU gets a real CPU, the offset is set so that the counter goes on from the noted value ([x86.c L5015-L5026](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L5015-L5026)). It makes no difference whether it is another real CPU or the same one. This happens after the thread was taken away, after a halt in which it slept ([kvm_main.c L6358-L6369](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/virt/kvm/kvm_main.c#L6358-L6369)), and when the program that runs the virtual machine has handled something and comes back to KVM ([x86.c L11481](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L11481), [kvm_main.c L205-L213](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/virt/kvm/kvm_main.c#L205-L213)), for example a write to a port. KVM first waits for a while in a loop when a guest halts ([kvm_main.c L3806-L3820](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/virt/kvm/kvm_main.c#L3806-L3820)). Conclusion: a halt that ends in that time does not touch the offset.
3. Step 2 also asks for an update ([x86.c L5035-L5036](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L5035-L5036)). It is done before the guest runs again ([L10737-L10743](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L10737-L10743)), and with a request open the guest is not entered ([L10945-L10953](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L10945-L10953)).
4. The update reads the counter of the host, then the clock of the host ([x86.c L3251-L3282](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L3251-L3282)). From the clock it computes what the counter of the guest should show: a first value plus the time since then ([L2498-L2505](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L2498-L2505)), which is the same for all CPUs that were set together ([L2699-L2711](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L2699-L2711)). If the counter shows less, the offset is raised. It is never lowered.
5. Within 100 ms all CPUs of the guest get an update, also those that only run ([x86.c L3416-L3440](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L3416-L3440)).

Step 3 is left out while KVM has one common reading of clock and counter for all CPUs. That needs the counter as the clock of the host ([x86.c L3025-L3035](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L3025-L3035)). Conclusion: with a counter that is not trusted this can be so only for the moment in which the host changes its clock.

The newest Linux does the same, with these differences:

| | v6.12 | newest |
|---|---|---|
| the other CPUs get their update | within 100 ms | at once, at most 10 times a second: [x86.c L2625-L2630](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/x86.c#L2625-L2630), [L1999-L2009](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/x86.c#L1999-L2009), [L9973](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/x86.c#L9973) |
| between the two readings | interrupts of the host are off | only the change of threads is off: [x86.c L1842-L1852](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/x86.c#L1842-L1852) |
| with the common reading, the value noted in the update | that of the common reading, which can be old: [x86.c L3242-L3264](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L3242-L3264), [L3302](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L3302) | that of now: [x86.c L1874-L1878](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/x86.c#L1874-L1878) |

## What follows for the guest

All of this section is conclusion from the steps above. The **lead** is how far the counter of a CPU is ahead of the computed value. **e** is the time that passes between the two readings in step 4.

- After step 2 and 4 the lead is the larger one of: old lead minus the time away, and e. After step 5 it is the larger one of: old lead, and e. In between it stays.
- Two CPUs of a guest differ by their leads. Of two that differ, the one that is behind is nearer to the computed value.
- e is the time of a few instructions, unless something comes between them. Everything that does is added to the counter in full: an interrupt of the host where they are on, a wait for the clock of the host, and if the host is a guest itself, all the time for which its CPU is taken away there.

| Question | Answer |
|---|---|
| Can the counter of one CPU go back? | Not by these steps: it goes on from the noted value or from a higher one. In v6.12 it can in the moment in which the host stops trusting its counter, if the noted value is that of an old common reading. It can also if the program that runs the virtual machine sets it |
| Can it stand still, or run faster afterwards? | The rate is always that of the host. What changes is the offset, and only while the guest does not run. So the guest sees a step forward between two instructions. If the counter was ahead, the step is shorter than the time away, or missing |
| Is the time away part of a block that is measured on one CPU? | Yes. The length is wrong only by the change of the lead: too short by at most the old lead, too long by at most the new one |
| How long do two CPUs differ? | Until the one that is ahead has been away for as long as its lead. An update does not take a lead back. A CPU that only runs keeps it |
| Do they drift? | The computed value goes by the clock of the host and a rate in whole kHz ([kvm_host.h L914](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/include/asm/kvm_host.h#L914)). If the counter is slower, the updates make up for it. If it is faster, a CPU that only runs gets ahead little by little |
| Can the guest correct its counter? | Only forward. A write changes the offset ([x86.c L3899-L3911](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L3899-L3911), [L3944-L3952](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L3944-L3952)), and the next update raises it again if it is below the computed value |

For measuring:

- A comparison of two counters holds until one of them is set again: when its CPU has halted for so long that its thread slept, was taken away, or has used something that the program below handles. Rarely also by step 5. A comparison from before a halt says nothing about the time after it.
- A time from one CPU to another, with a halt in it, needs the comparison after the wakeup and before the next halt. Or both ends are taken on one CPU.
- A comparison in which all CPUs run in a loop finds small differences, because nothing is set anew except by step 5. It does not show what happens with halts.

## Two levels

The host is itself a guest of an outer host.

| Question | Answer | Source |
|---|---|---|
| What does the inner guest read? | The outer host has the hardware add both: its own offset for the host, scaled by the rate that the host has set for its guest, plus the offset that the host has set. The rates are multiplied | [x86.c L2586-L2608](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L2586-L2608), [svm/nested.c L685-L694](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/svm/nested.c#L685-L694), [vmx/nested.c L2682-L2693](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/vmx/nested.c#L2682-L2693) |
| What if the outer host sets its offset while the inner guest runs? | The sum is computed anew. Conclusion: the counters of host and inner guest make the same step | [x86.c L2611-L2633](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L2611-L2633) |

- Conclusion: if the outer host trusts its counter and the host does not, all steps come from the host. If both do not, the leads of both add up.
- Conclusion: if the outer host takes the real CPU away while the inner guest runs, the time is part of the block, and nothing is set. If it does so between the two readings of step 4, the whole time becomes lead of one CPU of the inner guest.

## What a guest can read

| What | Changes | Source |
|---|---|---|
| clock page of a CPU, `MSR 4B564D01H`: a version, the counter and the time at the update, the rate | at each update. The version grows by 2 and is odd while it is written | [msr.rst L59-L123](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/Documentation/virt/kvm/x86/msr.rst#L59-L123), [x86.c L3160-L3212](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L3160-L3212) |
| bit 0 of its flags: "time measures taken across multiple cpus are guaranteed to be monotonic" | set only with the common reading, so not with a counter that is not trusted | [msr.rst L125-L137](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/Documentation/virt/kvm/x86/msr.rst#L125-L137), [x86.c L3304-L3309](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L3304-L3309) |
| page for steal time of a CPU, `MSR 4B564D03H`: a version, the time | the version at each step 2, the time only if the thread had to wait for a real CPU. Halting is not counted | [msr.rst L259-L304](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/Documentation/virt/kvm/x86/msr.rst#L259-L304), [x86.c L5042](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L5042), [L3748-L3764](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L3748-L3764) |

- Conclusion: the version of the clock page shows whether the counter may have been set. If a CPU reads the same version before and after a block, the host has not set its counter in between. If the version is another one, the host may have set it, or only looked at it.
- Conclusion: two counters can be compared, and the result used, as long as the versions of both CPUs stay the same. A CPU may read the page of another one ([x86.c L3181-L3186](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kvm/x86.c#L3181-L3186)).
- Conclusion: both pages tell only what the host directly below has done. What an outer host takes away or sets is in neither of them.
- Whether the pages exist is told by bits 3 and 5 of `EAX` in `CPUID` leaf 40000001H, and bit 24 tells whether the flag has a meaning ([kvm_para.h L19-L45](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/include/uapi/asm/kvm_para.h#L19-L45)).

## What kernels do as guests

| Kernel | Counters of two CPUs | Clock page |
|---|---|---|
| Linux | compared once when a CPU starts, if nothing speaks against the counter before ([tsc_sync.c L438-L452](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kernel/tsc_sync.c#L438-L452)), for 2 or 20 ms: each reads the last value of the other under a lock, and one step back is enough to fail: [L265-L323](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kernel/tsc_sync.c#L265-L323) | without bit 0 the largest time that any CPU has read so far is kept, and no CPU returns less: [pvclock.c L86-L110](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/arch/x86/kernel/pvclock.c#L86-L110) |
| FreeBSD | compared at start, 1,000 rounds. "The TSC seems unreliable in virtualized SMP environments": [tsc.c L543-L612](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/x86/x86/tsc.c#L543-L612), [L652-L661](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/x86/x86/tsc.c#L652-L661) | as Linux: [pvclock.c L131-L152](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/x86/x86/pvclock.c#L131-L152) |
| OpenBSD | used only if the CPU says that the rate is constant, then compared when a CPU starts, 2 rounds of 1 ms: [tsc.c L211-L226](https://github.com/openbsd/src/blob/c6238d555598004b4dd9a7b5bae513f71b0019ae/sys/arch/amd64/amd64/tsc.c#L211-L226), [L437-L478](https://github.com/openbsd/src/blob/c6238d555598004b4dd9a7b5bae513f71b0019ae/sys/arch/amd64/amd64/tsc.c#L437-L478) | used only if the host knows bit 0. Where the bit is not set, as Linux: [pvclock.c L164-L172](https://github.com/openbsd/src/blob/c6238d555598004b4dd9a7b5bae513f71b0019ae/sys/dev/pv/pvclock.c#L164-L172), [L353-L356](https://github.com/openbsd/src/blob/c6238d555598004b4dd9a7b5bae513f71b0019ae/sys/dev/pv/pvclock.c#L353-L356) |
| NetBSD | compared when a CPU starts, 1,000 rounds, the smallest difference counts. More than 1,000 steps and the counter is not used. Not used either under two other hosts, one of which "doesn't advance guest tsc constantly unless the vcpu is pinned to a physical cpu": [tsc.c L318-L336](https://github.com/NetBSD/src/blob/ae3977aefbbf62170a34f30e686fd2e55e8def32/sys/arch/x86/x86/tsc.c#L318-L336), [L240-L260](https://github.com/NetBSD/src/blob/ae3977aefbbf62170a34f30e686fd2e55e8def32/sys/arch/x86/x86/tsc.c#L240-L260) | not looked up |

- When a guest may compare the counters of two CPUs: no statement found except bit 0 above. The text that comes with KVM says that "there is no way to guarantee the TSC remains in perfect synchronization unless it is explicitly guaranteed by the architecture" ([timekeeping.rst L465-L468](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/Documentation/virt/kvm/x86/timekeeping.rst#L465-L468)).
- Conclusion: all these comparisons are made at start, with both CPUs in a loop. They do not see what comes with halting later.

## Tried

With KVM on an AMD CPU, 2027-01-01. The kernel runs in a virtual machine, and that one runs in another virtual machine. 8 CPUs, unless something else is said. Two clocks are compared by 30 questions and answers, which give a limit on both sides, 90 to 150 ns apart.

**One clock ahead.** One boot, 2,000 rounds. In each, all CPUs halted for 1 ms and were then compared with the first one. In 1,981 rounds no clock was ahead of the middle one by 500 ns or more. In 4 rounds one was ahead by more than 2 us, and none was ever behind by that much. That CPU was then compared with all others three times:

| Ahead by | Compared at once | After running for that time and 1 ms more | After halting for that time and 1 ms more |
|---|---|---|---|
| 5.9 us | of all seven, by 5.6 to 5.9 us | the same | gone |
| 7.5 us | of all seven, by 7.5 to 7.6 us | the same | gone |
| 4.0 us | of all seven, by 3.9 to 4.0 us | the same | gone |
| 5.0 us | of all seven, by 5.0 us | the same | gone |

In the first case another one was ahead by 0.3 us itself, and still was after that.

- That is what follows from the steps above for a lead. Four cases in one boot, and why it came about was not seen. Only halts longer than the lead were tried. So this does not tell whether the lead gets smaller by the time away, or is gone after each halt.
- A clock that seems to be behind the first one can also mean that the first one is ahead. Only a comparison with the others tells which.

**One clock against the timer of the same CPU.** Four boots, windows of 1 ms. Three of them did not get further than these windows, because of a mistake in the other part of the test. One reading of both mostly takes 7 to 14 us here, once it was 65, so differences much below 1 % cannot be told.

| CPUs that run | Windows | Differ by less than 1 % | By 1 to 10 % | By more |
|---|---|---|---|---|
| 1 | 8,000 | 8,000 | 0 | 0 |
| 8 | 64,000 | 63,977 | 23 | 0 |

- The largest difference was 75 us. Where the 23 come from was not looked at. Long readings would do it.
- KVM's timer goes by the clock of the computer underneath. So this shows that the counter follows that clock, not that both are right.
- Some windows were much longer than 1 ms, because the CPU was away. Clock and timer say the same there: in eight of the longest, of 18 to 23 ms, they differ by 1 us at most. So the time away is part of the block.

**The rate of the clock.** At the start the kernel counts the steps of the counter and of its own timer while the interval timer, which has a known rate, runs for 50 ms. At first it took the result if the two fitted each other. That does not notice if the CPU was away when the 50 ms were over: then both are too high by the same factor, and every time after that is given too short.

| Good boots of this kernel | Rate more than 1 % above the median | Highest |
|---|---|---|
| with KVM, 162 | 0 | 0.14 % |
| without KVM, 175 | 10 | 16.5 % |

- All tries in these boots were as expected, also in the one with 16.5 %. With KVM one boot of the kernel of smp-locks was 5 % too high. It was not one of those that measured.
- Two measurements in a row that agree in their steps are not enough either. Without KVM, with 3 real CPUs for 8, both were 3.8 % too high once.
- The boots that measured in [smp-locks](https://github.com/DokaDev/smp-locks) lie within 0.04 % of their median.

So now each measurement has bounds. The counter is read before and after the start, and before and after each look at the interval timer. The 50 ms are at least as long as from after the start to before the last look that found it running, and at most as long as from before the start to after the first look that found it at its end. The middle of the two counts, from the first measurement whose bounds are at most 0.1 % apart.

| 8 CPUs | Measurements | Bounds at most 0.1 % apart | The middle of those is off by at most |
|---|---|---|---|
| with KVM | 60 in one boot | 54, the closest 0.06 % | 0.018 % |
| without KVM | 260 in two boots | 206 | 0.035 % |
| without KVM, 3 real CPUs for 8 | 400 in two boots | 135 | 0.038 % |

- "Off" is from the one rate that lies within the bounds of all measurements of a boot. There was one in each of the five boots. With KVM it is known only within 0.04 %, and "off" is from the middle of that.
- With KVM the limit cannot be 0.05 %: one reading takes too long there.
- In 48 boots of the kernel with this rule it took 1 to 3 measurements. At the end of a boot the rate is measured once more: 31 of them got that far, and both were at most 0.023 % apart.
- With the CPU held for 2 ms on purpose at the end of three of four measurements, two that agree gave a rate 4 % too high, at the start and at the end, and the boot looked good. The bounds gave the right rate after 4.
