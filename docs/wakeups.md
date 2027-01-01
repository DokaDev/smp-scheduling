<!-- SPDX-License-Identifier: GPL-2.0-or-later -->
# Wakeups: messages between CPUs, halting, and how a wakeup is lost

Read in manuals, source and one paper, retrieved 2026-12-26 to 2027-01-01. Nothing here was tried or measured on a machine, except what is marked as seen in "A lost wakeup that looks only slow". What already stands in the notes on [memory order](https://github.com/DokaDev/smp-locks/blob/main/docs/memory-order.md) and on the [rules of one CPU](https://github.com/DokaDev/context-switching/blob/main/docs/cpu-rules.md) is linked and not repeated.

| Short | Source |
|---|---|
| Intel 2 | [Software Developer's Manual, volume 2](https://cdrdv2.intel.com/v1/dl/getContent/671110), 325383, revision 093, September 2026 |
| Intel 3A | [the same, volume 3A](https://cdrdv2.intel.com/v1/dl/getContent/671190), 253668, revision 093, September 2026 |
| KVM, Linux | [Linux](https://github.com/torvalds/linux/tree/a79543c10b2022bbe6bc557a4c2f945f3b959e9e), commit of 2026-12-24 |
| other kernels | the commits named in [existing-kernels.md](existing-kernels.md) |
| QEMU | [QEMU 10.0.13](https://gitlab.com/qemu-project/qemu/-/tree/v10.0.13), only the one file that is linked |
| DVH | [Lim, Nieh: Optimizing Nested Virtualization Performance Using Direct Virtual Hardware](https://www.cs.columbia.edu/~nieh/pubs/asplos2020_dvh.pdf), ASPLOS 2020 |

`§` is a section number, a name in capitals after Intel 2 is the page of that instruction. "Conclusion:" marks what is not a statement of a source.

**Not looked up: the manuals of AMD.** Their site refuses programs. What is said here about the CPU is Intel's text. Where AMD's text was read for the notes on one CPU, those are linked.

## A message to another CPU

The message is an interrupt that one CPU asks the interrupt controller of another one to raise, by a write to its own interrupt command register.

| Question | Answer | Source |
|---|---|---|
| When does it arrive? | No statement found, neither a time nor a limit | Intel 3A §13.6, §13.7, §13.12 |
| Does the sender learn that it has arrived? | Not in x2APIC mode: the bit for that does not exist there. Conclusion: who has to know needs an answer through memory | Intel 3A §13.12.9 |
| Can it get lost on the way? | What cannot be delivered is tried again by the hardware, except the start-up message | Intel 3A §13.6.3, §13.7 |
| In which order do messages of several CPUs arrive? | Not fixed: "non-architectural" | Intel 3A §13.7 |
| Does the receiver see what was written before the message was sent? | Not by itself in x2APIC mode: the write to the register "may complete before all preceding stores are globally visible". With `MFENCE; LFENCE` or a serializing instruction before it: yes | Intel 3A §13.12.3 |
| The same with the older access through memory | Yes, that access serializes | Intel 3A §13.12.3 |
| What happens to a second message with the same number? | See below | Intel 3A §13.8.4 |

On AMD Linux leaves the fence out: [memory order, "What serializes"](https://github.com/DokaDev/smp-locks/blob/main/docs/memory-order.md#what-serializes).

Conclusion: the fence is not needed for data that both sides touch only under one lock. The sender has the lock, by a locked instruction, before it changes the queue and sends. A receiver that comes too early finds the lock taken and waits until the change is visible. It is needed for a word that the receiver reads without the lock.

**Messages of one number are not counted.** For each number there is one bit for "has come" and one bit for "is being handled". A message sets the first. When the handler starts, the bit moves to the second. So at most two can be under way, one in the handler and one behind it, and any more "are collapsed into the single bit" (Intel 3A §13.8.4).

- Conclusion: a handler has to look for all the work there is, not for one piece for each message.
- Conclusion: a message that is sent after the handler has started is not swallowed by it. The handler runs once more. What was written before a swallowed message is visible to the handler run that the waiting bit still stands for, if the writes were made visible before sending.
- Conclusion: the bit "has come" is a memory for exactly one wakeup. It stays set as long as interrupts are off.
- NMI, SMI, INIT and the start-up message go past these bits (Intel 3A §13.8.4). Several NMIs before the first one is delivered become one (Intel 3A §7.7.3).
- A message waits behind interrupts of a higher or the same priority class, the upper 4 bits of the number, that are being handled (Intel 3A §13.8.3), and as long as interrupts are off.

## Halting

`STI; HLT` is one step for interrupts that were off before: [rules of one CPU, "Interrupts on and off"](https://github.com/DokaDev/context-switching/blob/main/docs/cpu-rules.md#interrupts-on-and-off), with the sections of both manufacturers. In addition:

| Case | What happens | Source |
|---|---|---|
| an interrupt already waits, `STI; HLT` | it is held back until after `HLT` and then ends it, so the CPU wakes at once. Conclusion from the two pages | Intel 2 STI, HLT |
| an interrupt comes between `STI` and `HLT`, interrupts on before | the handler runs, returns to `HLT`, and the CPU halts. What the handler has noted is not looked at. Conclusion from the same pages | Intel 2 STI, HLT |
| what ends `HLT` | an enabled interrupt, NMI, SMI, a debug exception, `BINIT#`, `INIT#`, `RESET#` | Intel 2 HLT |
| where it goes on | after `HLT`, when the handler has returned | Intel 2 HLT |
| two threads in one core | only the thread that executes `HLT` halts | Intel 2 HLT |

- A write to memory is not among the things that end `HLT`. Conclusion: every task that is put into the queue of a halted CPU needs a message, or an interrupt that comes anyway.
- Conclusion: the end of `HLT` says only that something came, not that there is work. So it stands in a loop that looks.

`MONITOR` and `MWAIT` wait for a write to a line of memory instead, and were **only read about**, nothing here is meant to use them:

- `MONITOR` watches a range of write-back memory, its size is given by `CPUID` leaf 05H. The word has to be looked at once more between `MONITOR` and `MWAIT`. If the write has come in between, `MWAIT` does not wait (Intel 2 MONITOR, MWAIT; Intel 3A §11.10.4).
- Other events end `MWAIT` too. So it also stands in a loop (Intel 2 MWAIT).
- Conclusion: a CPU that waits this way needs no message. Linux and others leave it out then: [core.c L1095-L1114](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/sched/core.c#L1095-L1114), [L1223-L1260](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/sched/core.c#L1223-L1260), [cpu_machdep.c L795-L815](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/x86/x86/cpu_machdep.c#L795-L815).
- In a virtual machine KVM handles both as if they did nothing, if it does not report them as unknown: [x86.c L850-L868](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/x86.c#L850-L868). Conclusion: the loop around `MWAIT` then runs without rest.

## The lost wakeup

One side looks, finds nothing and goes to sleep. The other side makes something ready and wakes whoever sleeps. If the second happens between the look and the sleep, nobody is woken, and the one who sleeps stays there. The same pattern occurs twice:

| | A task that waits | A CPU without work |
|---|---|---|
| looks at | the condition: lock free, data there, other task ended | its queue, and those it can take from |
| notes | "I sleep", a place in a list | "I have nothing to do" |
| sleeps by | giving up the CPU | `HLT` |
| is woken by | being put into a queue | a message |
| lost means | the task sleeps for good | the work lies there until the next interrupt |

### Note first, look again

| Sleeping side | Waking side |
|---|---|
| 1. writes "I sleep" | 1. writes the condition |
| 2. reads the condition | 2. reads "I sleep" |
| 3. condition holds: takes the note back, goes on. Else: sleeps | 3. if noted: wakes |

- These are two writes and two reads crosswise, the pattern SB in [memory order, "Small tries"](https://github.com/DokaDev/smp-locks/blob/main/docs/memory-order.md#small-tries). x86_64 allows that both read the old value (Intel 3A §11.2.3.4). Then both are wrong: one sleeps, the other one wakes nobody.
- Needed: a sequentially consistent fence between 1 and 2 on **both** sides, or sequentially consistent accesses for all four. On one side only it is not enough. Release and acquire do not forbid it. On x86_64 an exchange with memory for both writes does as well, since locked instructions are not passed by reads (Intel 3A §11.2.2).
- The second look has to come after the note. The same two lines in the other order lose the wakeup even without any reordering.
- From 2 on the sleeping side can be woken, although it still runs. If it goes on instead of sleeping, a wakeup may already be on its way: taking the note back has to be the same step as deciding who of the two was first, for example one exchange of the state, or has to happen behind the lock of the state.

Found in:

| Kernel | Where | How the order is made |
|---|---|---|
| Linux, tasks | [sched.h L203-L252](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/include/linux/sched.h#L203-L252), [core.c L4414-L4415](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/sched/core.c#L4414-L4415) | the state is written with a full barrier after it; who wakes has a full barrier after taking the lock of the task |
| Linux, waiting on a word in memory of a program | [waitwake.c L10-L108](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/futex/waitwake.c#L10-L108) | a count of those who wait, and a full barrier on both sides. The comment draws the two writes and two reads |
| FreeBSD, CPU without work | [sched_ule.c L3242-L3257](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/kern/sched_ule.c#L3242-L3257), [L1262-L1267](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/kern/sched_ule.c#L1262-L1267) | a sequentially consistent fence on both sides |
| FreeBSD, the step before halting | [cpu_machdep.c L632-L674](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/x86/x86/cpu_machdep.c#L632-L674) | the same, then interrupts off, one more look, `sti; hlt` |
| KVM, CPU of a guest | [svm.c L4054-L4068](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L4054-L4068) | the interrupt is noted, full barrier, then the look whether the guest runs |

### Both behind one lock

The sleeping side looks and notes while it holds a lock. The waking side changes the condition while it holds the same lock, and looks for sleepers.

- Needed: that of the lock, acquire and release, nothing more. Whoever gets the lock second sees everything the first one did ([memory order, "The rules of the language"](https://github.com/DokaDev/smp-locks/blob/main/docs/memory-order.md#the-rules-of-the-language)).
- The lock must not be given back before the note is written. If the condition has a lock of its own and the list another one, the second is taken before the first is given back ([proc.c L418-L452](https://github.com/mit-pdos/xv6-public/blob/eeb7b415dbcb12cc362d0783e41c3d1f44066b17/proc.c#L418-L452), [kern_synch.c L182-L194](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/kern/kern_synch.c#L182-L194)), or the note is complete before the first is given back, and is looked at again before the switch ([kern_synch.c L215-L219](https://github.com/openbsd/src/blob/c6238d555598004b4dd9a7b5bae513f71b0019ae/sys/kern/kern_synch.c#L215-L219), [L346-L360](https://github.com/openbsd/src/blob/c6238d555598004b4dd9a7b5bae513f71b0019ae/sys/kern/kern_synch.c#L346-L360)).
- A task that has given the lock back and not yet left the CPU can be woken. See the next section.
- The waking side may change the condition without the lock if it takes the lock afterwards to look for sleepers, and the sleeping side looks at the condition while it holds the lock. The lock then does the work of the fences. Conclusion: whoever comes second to the lock either sees the change or is seen in the list. A shortcut that looks at the list before taking the lock brings the pattern from above back, and with it the fences. Linux has exactly that in its wait on a word, see the table.

### A wakeup that is remembered

The wakeup is stored, as a count or as one bit, and whoever wants to sleep first uses up what is stored.

- Needed: looking, using up and noting "I sleep" are one indivisible change of **one** word, and waking is an indivisible change of the same word. There are not two places then, and the crosswise reading cannot occur: changes of one word have one order that all CPUs agree on ([memory order, "Small tries"](https://github.com/DokaDev/smp-locks/blob/main/docs/memory-order.md#small-tries)).
- So that data written before the wakeup is seen: release for waking, acquire for using up.
- One bit remembers one wakeup, further ones are swallowed. That is enough if the one who is woken looks for everything there is, and wrong if each wakeup stands for one thing. A count remembers all. Conclusion: it needs a rule for when it runs over.
- The bit "has come" of the interrupt controller is such a memory. So "interrupts off, look, `STI; HLT`" loses nothing as long as the other side sends a message **every** time. If it sends one only when it reads "has nothing to do", that reading is half of the crosswise pattern again, and the note needs its fence or the lock.

### Interrupts while looking

- With interrupts on between the look and `HLT`, a message can come in between, be handled, and be gone when the CPU halts. Interrupts are turned off before the last look and turned on by `STI` right before `HLT`: [idle.c L311-L341](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/sched/idle.c#L311-L341), [cpu.c L1524-L1537](https://github.com/NetBSD/src/blob/ae3977aefbbf62170a34f30e686fd2e55e8def32/sys/arch/x86/x86/cpu.c#L1524-L1537), [cpu_machdep.c L650-L665](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/x86/x86/cpu_machdep.c#L650-L665).
- The other way is a handler that does not return to the `HLT` but chooses a task itself, as with a CPU that halts in a task of its own: [idle.S L12-L15](https://github.com/seL4/seL4/blob/8ba0f98b6fd20a74b8eae9cf8ce9eee3d91c291d/src/arch/x86/idle.S#L12-L15).

### Leaving out messages

A message is needed only if the other CPU would not look by itself. Cases in which kernels leave it out:

| Case | Why it is safe | Example |
|---|---|---|
| the CPU looks in a loop | it reads the word itself. It has to take the note "I look" back first and look again before it halts | [idle.c L298-L307](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/sched/idle.c#L298-L307), [sched_ule.c L1243-L1285](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/kern/sched_ule.c#L1243-L1285) |
| a message is already on its way | the one that comes finds all the work. Whoever sends has to take the note "on its way" by an exchange or under a lock, the handler clears it before it looks | [sched_ule.c L1243-L1285](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/kern/sched_ule.c#L1243-L1285), [kern_runq.c L386-L406](https://github.com/NetBSD/src/blob/ae3977aefbbf62170a34f30e686fd2e55e8def32/sys/kern/kern_runq.c#L386-L406) |
| the queue was not empty | whoever made it not empty has already sent one | [schedule.cpp L189-L217](https://github.com/managarm/managarm/blob/b7adf58e0ec9b2414070210c2c7cd94c4c9af220/kernel/thor/generic/schedule.cpp#L189-L217) |
| the CPU runs something at least as important | it looks when the turn is over | [kern_sched.c L273-L304](https://github.com/openbsd/src/blob/c6238d555598004b4dd9a7b5bae513f71b0019ae/sys/kern/kern_sched.c#L273-L304), [tcb.c L442-L461](https://github.com/seL4/seL4/blob/8ba0f98b6fd20a74b8eae9cf8ce9eee3d91c291d/src/object/tcb.c#L442-L461) |

### A lost wakeup that looks only slow

A lost message does not have to show as a hang. Whatever interrupt comes next ends the halt, the CPU looks again and takes what has lain there. If nothing else comes, it is its own timer. The count of that timer has 32 bits (Intel 3A §13.5.4), and one step is 1 ns in the virtual machines used here ([lapic.h L21](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/lapic.h#L21), without KVM the same was counted). So a CPU that halts with its timer set far ahead wakes after 4.29 s at the latest. A kernel that loses wakeups can look only slow, and a limit of 20 s for a whole try is not reached by a few losses.

Seen in the test kernel, with mistakes put in on purpose, without KVM:

- The messages of the scheduler to the second of 4 CPUs were not sent. Four tasks that wake each other in pairs, on two CPUs, did all their 800 wakeups and ended, in 12.9 s. Without the mistake it was 7 to 86 ms in 133 boots, with and without KVM. The CPU halted for up to 4,289 ms beside a task that was ready. That was the only thing that failed the try: it looks for such halts, with a limit of 500 ms.
- One message in eight was not sent, 3 CPUs. Two tasks that wait for one lock, 20 rounds, took 8,648 ms. Without the mistake it was 15 to 66 ms in seven boots. The try said "as expected": all rounds were done, and it did not look at the time. Two waits of 4.29 s would fit, which was not looked at more closely.

What follows for tests:

- Look at the time. Each try has a limit of its own, below the longest halt. To see a halt beside a ready task it has to be known since when the task is ready, also if it was woken through a lock or a list.
- Or look for the mark that the loss leaves: a CPU that halts and is not noted as one that has nothing to do. Whoever took the note away had to call it, and nobody else will. In a right kernel that lasts only for a moment, so one has to look again after a while. Tried in the kernel here: when the last task of a try has ended, its CPU looks at the other ones, for up to 0.5 s in all. In 4,792 tries of right kernels there was none. Two mistakes that no other try had noticed were found by it, without KVM: a call left out when the timer also ends the turn, in 11 and 10 tries of two runs, and only one CPU called where several had to be, in 3 and 5. In a third run, with fewer ways, the first one never had an effect. The second one left out 70 calls in one boot, and one try found it, in another boot none did. So most losses are not found like this: the mark goes with the next interrupt that ends the halt, also with that of the CPU's own timer.
- Conclusion: a tick on CPUs that halt makes such a loss shorter, and harder to find.

None of the places read in other kernels says that it is there against lost messages. Three that limit a halt, or seem to:

- FreeBSD: a CPU without work sets its timer at most about a second ahead, also if nothing is due ([kern_clocksource.c L228-L261](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/kern/kern_clocksource.c#L228-L261), [L752-L783](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/kern/kern_clocksource.c#L752-L783)), and looks at the length of its queue after each halt ([sched_ule.c L3192-L3271](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/kern/sched_ule.c#L3192-L3271)). Conclusion: a lost message costs about a second there at most.
- Linux: only the CPU that kept the time last has such a limit, the others halt until something is due ([tick-sched.c L894-L913](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/time/tick-sched.c#L894-L913)). After a halt the loop asks for the flag "choose again", not for the queue ([idle.c L309](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/sched/idle.c#L309)).
- seL4 without the newer scheduler: a tick on an idle CPU too. But it counts only the turn of a thread that runs, and the queues are looked at only if a new choice was asked for: [thread.c L372-L379](https://github.com/seL4/seL4/blob/8ba0f98b6fd20a74b8eae9cf8ce9eee3d91c291d/src/kernel/thread.c#L372-L379), [L676-L700](https://github.com/seL4/seL4/blob/8ba0f98b6fd20a74b8eae9cf8ce9eee3d91c291d/src/kernel/thread.c#L676-L700). Conclusion: with one domain this tick does not find a thread that lies there.

## Woken before the registers are saved

A task that goes to sleep is visible to others before it has left its CPU: in the list of those who wait, or in a queue. If another CPU takes it then, it loads registers that are old, and two CPUs run on one stack.

| Way | How | Kernels |
|---|---|---|
| a lock is held across the switch | taken before the task becomes visible, given back by the next task on the same CPU, when it already runs on its own stack | xv6: the lock of the task [proc.c L445-L463](https://github.com/mit-pdos/xv6-riscv/blob/fa2ddcb7ca87a77af579380a6eafd5aff163b44f/kernel/proc.c#L445-L463), for x86 the one of the table [proc.c L323-L356](https://github.com/mit-pdos/xv6-public/blob/eeb7b415dbcb12cc362d0783e41c3d1f44066b17/proc.c#L323-L356). OpenBSD [sched_bsd.c L396-L409](https://github.com/openbsd/src/blob/c6238d555598004b4dd9a7b5bae513f71b0019ae/sys/kern/sched_bsd.c#L396-L409). NetBSD [kern_synch.c L730-L743](https://github.com/NetBSD/src/blob/ae3977aefbbf62170a34f30e686fd2e55e8def32/sys/kern/kern_synch.c#L730-L743), [L822-L841](https://github.com/NetBSD/src/blob/ae3977aefbbf62170a34f30e686fd2e55e8def32/sys/kern/kern_synch.c#L822-L841). Zircon [reschedule L1332-L1460](https://fuchsia.googlesource.com/fuchsia/+/962a0109f90bec24d5ab5aac0d08fd893bff7da9/zircon/kernel/kernel/scheduler/reschedule.rs#1332). SerenityOS [Scheduler.cpp L280-L355](https://github.com/SerenityOS/serenity/blob/3570ce800d450e2461ade17ffc8375848d7a768d/Kernel/Tasks/Scheduler.cpp#L280-L355). seL4: one lock around the whole kernel |
| a mark "still on its CPU", and the next CPU waits | cleared by the next task, with release; read in a loop, with acquire, before the registers are loaded | Linux [core.c L5198-L5224](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/sched/core.c#L5198-L5224), [L4513](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/sched/core.c#L4513). FreeBSD: in the place of the lock of the task a lock that is always taken [kern_mutex.c L979-L1010](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/kern/kern_mutex.c#L979-L1010), [cpu_switch.S L72-L141](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/amd64/amd64/cpu_switch.S#L72-L141) |
| the mark, and the task goes back to the CPU it is still on | that CPU puts it into its queue after the switch. Nobody waits | Linux, if the two CPUs share no cache or the other one has nothing else to run [core.c L4481-L4502](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/sched/core.c#L4481-L4502), [L4127-L4176](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/sched/core.c#L4127-L4176) |
| the mark, and who takes the task puts it back | the task is tried again later | ToaruOS [process.c L771-L799](https://github.com/klange/toaruos/blob/60b54503807a38ae1f0692d44cf8b569301febbc/kernel/sys/process.c#L771-L799), cleared in [irq.S L228-L236](https://github.com/klange/toaruos/blob/60b54503807a38ae1f0692d44cf8b569301febbc/kernel/arch/x86_64/irq.S#L228-L236) |
| first onto another stack, then visible | the registers are saved, the CPU goes to a stack of its own, and only there the lock of the task is given back | Managarm [thread.cpp L32-L78](https://github.com/managarm/managarm/blob/b7adf58e0ec9b2414070210c2c7cd94c4c9af220/kernel/thor/generic/thread.cpp#L32-L78) |

- Order of memory for the mark: the pattern MP in [memory order](https://github.com/DokaDev/smp-locks/blob/main/docs/memory-order.md#small-tries). The saved registers and everything on the stack are the data, the mark is the flag: release when clearing, acquire when reading. Linux says the same in its comment [core.c L4253-L4334](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/sched/core.c#L4253-L4334). On x86_64 plain writes and reads already do that, for the compiler it has to be written down.
- The mark is set before the task becomes visible as running, and cleared as the last thing that touches the old stack. Conclusion: whatever clears it must not use that stack any more, not even for a return address.
- Conclusion: who waits in a loop for the mark, with interrupts off and a lock held, depends on the other CPU finishing its switch. If that one needs the same lock, both wait for good. In a virtual machine the other CPU may not be running at all.
- **Cancelling.** If the task is woken while it has noted that it sleeps and not yet left the CPU, several kernels only set its state back, and it goes on without a switch: Linux [core.c L3979-L4003](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/sched/core.c#L3979-L4003), OpenBSD [sched_bsd.c L487-L489](https://github.com/openbsd/src/blob/c6238d555598004b4dd9a7b5bae513f71b0019ae/sys/kern/sched_bsd.c#L487-L489) and [L346-L360](https://github.com/openbsd/src/blob/c6238d555598004b4dd9a7b5bae513f71b0019ae/sys/kern/kern_synch.c#L346-L360), NetBSD [kern_synch.c L933-L942](https://github.com/NetBSD/src/blob/ae3977aefbbf62170a34f30e686fd2e55e8def32/sys/kern/kern_synch.c#L933-L942), FreeBSD [subr_sleepqueue.c L558-L566](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/kern/subr_sleepqueue.c#L558-L566).
- **The end of a task** is the same question: its stack is in use until the last switch is over. Given back by the next task on that CPU: Linux [core.c L5528-L5544](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/kernel/sched/core.c#L5528-L5544). By the task without work of that CPU: OpenBSD [kern_sched.c L185-L188](https://github.com/openbsd/src/blob/c6238d555598004b4dd9a7b5bae513f71b0019ae/sys/kern/kern_sched.c#L185-L188). By another task after the mark is clear: ToaruOS [process.c L1006-L1010](https://github.com/klange/toaruos/blob/60b54503807a38ae1f0692d44cf8b569301febbc/kernel/sys/process.c#L1006-L1010).

## Changing a gate while other CPUs run

A gate is the entry of the interrupt table for one number, 16 bytes in 64-bit mode. The address of the handler is in three pieces: bytes 0-1, 6-7 and 8-11 (Intel 3A §7.14.1).

- **No promise found that a CPU reads the 16 bytes at once**, and no rule for changing a gate in use. Read for it: Intel 3A §7.10 to §7.14 and §11.1, where §11.1.3 is about changed code only, and Intel 2 LIDT.
- Promised as one access is at most an aligned 8-byte word, or 8 bytes that lie within one line of the cache. 16 bytes only for some vector moves that are named. What lies across two lines is not promised on the CPUs listed there: Intel 3A §11.1.1. Conclusion: a gate that is written as two words is mixed in between, however it is read.
- For segment descriptors there is a rule: mark it as not present with a locked instruction, change the fields, mark it as present with a locked instruction (Intel 3A §11.1.2.1). Gates are not named there. Conclusion: for a gate this is no way while the interrupt can come, a gate that is not present ends in an exception (§7.15, number 11).
- The table "should be aligned on an 8-byte boundary", for speed (Intel 3A §7.10). Conclusion: a table that is aligned only to 8 can have gates across two lines. Aligned to 16 it has none, and still nothing promises one read.
- QEMU 10.0.13 without KVM reads a gate in three accesses of 4 bytes, at 0, 4 and 8: [seg_helper.c L953-L956](https://gitlab.com/qemu-project/qemu/-/blob/v10.0.13/target/i386/tcg/seg_helper.c#L953-956). Conclusion: a write by another CPU between two of them gives an address that is part old and part new.
- `LIDT` may be used "to change from one IDT to another" (Intel 3A §7.10). Conclusion: that is the way without a mixed gate, a second table that is complete before, and each CPU loads it for itself. None of the kernels below was found to change a handler like that.

| Kernel | What changes when a handler changes |
|---|---|
| Linux | not the gates. All are written at the start, then the table is read-only: [idt.c L294-L325](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kernel/idt.c#L294-L325); later attempts are refused: [L353-L363](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kernel/idt.c#L353-L363). Behind them is a list for each CPU from the number to the device ([irq.c L228-L284](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kernel/irq.c#L228-L284)), and for the timer a pointer ([apic.c L1034-L1063](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kernel/apic/apic.c#L1034-L1063)). Where a pointer is taken back, it waits until no CPU can still be in the old handler: [irq.c L318-L330](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kernel/irq.c#L318-L330) |
| FreeBSD | for the timer a pointer behind a gate that stays: [local_apic.c L598-L599](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/x86/x86/local_apic.c#L598-L599), [L1485-L1490](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/x86/x86/local_apic.c#L1485-L1490). Gates of devices are written at run time, field by field ([machdep.c L515-L532](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/amd64/amd64/machdep.c#L515-L532)), but what is written depends only on the number, and it is never taken back, because "other cpus may have a valid vector": [local_apic.c L1825-L1865](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/x86/x86/local_apic.c#L1825-L1865). For a new kind of message a number that is free gets its gate before the first message is sent: [L2390-L2425](https://github.com/freebsd/freebsd-src/blob/fb182ea22705860dd1e33f7b58bb8432f316754d/sys/x86/x86/local_apic.c#L2390-L2425) |
| NetBSD | the gate, at run time. In the usual configuration ([GENERIC L79](https://github.com/NetBSD/src/blob/ae3977aefbbf62170a34f30e686fd2e55e8def32/sys/arch/amd64/conf/GENERIC#L79)) each CPU has its own table ([idt.c L236-L254](https://github.com/NetBSD/src/blob/ae3977aefbbf62170a34f30e686fd2e55e8def32/sys/arch/x86/x86/idt.c#L236-L254)), and the CPU that owns it writes, with interrupts off: [intr.c L784-L829](https://github.com/NetBSD/src/blob/ae3977aefbbf62170a34f30e686fd2e55e8def32/sys/arch/x86/x86/intr.c#L784-L829). To move an interrupt to another CPU the source is switched off first, then the gate is written, then the source is switched on: [L2008-L2060](https://github.com/NetBSD/src/blob/ae3977aefbbf62170a34f30e686fd2e55e8def32/sys/arch/x86/x86/intr.c#L2008-L2060) |
| SerenityOS | not the gates, the table is read-only after the start: [Interrupts.cpp L31-L32](https://github.com/SerenityOS/serenity/blob/3570ce800d450e2461ade17ffc8375848d7a768d/Kernel/Arch/x86_64/Interrupts.cpp#L31-L32). Behind them are lists under a lock: [InterruptManagement.cpp L90-L99](https://github.com/SerenityOS/serenity/blob/3570ce800d450e2461ade17ffc8375848d7a768d/Kernel/Arch/x86_64/InterruptManagement.cpp#L90-L99), [L286-L299](https://github.com/SerenityOS/serenity/blob/3570ce800d450e2461ade17ffc8375848d7a768d/Kernel/Arch/x86_64/InterruptManagement.cpp#L286-L299) |
| ToaruOS | not the gates: [idt.c L61-L124](https://github.com/klange/toaruos/blob/60b54503807a38ae1f0692d44cf8b569301febbc/kernel/arch/x86_64/idt.c#L61-L124). Behind them up to four pointers for each of the 16 numbers of devices: [L176-L184](https://github.com/klange/toaruos/blob/60b54503807a38ae1f0692d44cf8b569301febbc/kernel/arch/x86_64/idt.c#L176-L184), [L441-L450](https://github.com/klange/toaruos/blob/60b54503807a38ae1f0692d44cf8b569301febbc/kernel/arch/x86_64/idt.c#L441-L450) |

Two other structures that the CPU reads by itself:

- **The stacks in the TSS.** Found is only that the CPU loads them from there when an interrupt comes (Intel 3A §7.14.4, §7.14.5), nothing about changing them. The first one begins at byte 4 (figure 10-11). Conclusion: in a TSS that is aligned to 8 none of them is. If each CPU has its own TSS and only that CPU writes it, no other CPU can read half a value, and what is left is an interrupt on the same CPU between two writes.
- **Entries of page tables.** Here the manual does say what to do: every CPU that uses them has to drop what it has kept of the old entry, and until then the addresses are not used or the software is prepared for both (Intel 3A §5.10.5). From not present to present nothing has to be dropped (§5.10.4.3). Conclusion: an entry is 8 bytes and aligned, so it can be written in one access (§11.1.1).

## In a virtual machine

What KVM does for an AMD CPU, by its source. What leaves the machine at all: [rules of one CPU, "In a virtual machine"](https://github.com/DokaDev/context-switching/blob/main/docs/cpu-rules.md#in-a-virtual-machine-kvm-on-amd).

**Halting**, `kvm_vcpu_halt` [kvm_main.c L3911-L3981](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/virt/kvm/kvm_main.c#L3911-L3981):

1. KVM looks in a loop for a while whether something has come for the CPU.
2. If not, the thread that stands for the CPU sleeps in the kernel underneath ([L3833-L3863](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/virt/kvm/kvm_main.c#L3833-L3863)), and has to be woken and scheduled there.

- The time of the loop is kept for each CPU of the guest. It begins with 0, goes to 10 µs and then doubles, up to 200 µs, whenever a halt took longer than the loop but less than 200 µs. A halt above 200 µs halves it: [kvm_main.c L80-L98](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/virt/kvm/kvm_main.c#L80-L98), [L3770-L3806](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/virt/kvm/kvm_main.c#L3770-L3806), [L3958-L3978](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/virt/kvm/kvm_main.c#L3958-L3978), [kvm_host.h L80](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/include/asm/kvm_host.h#L80). These are the settings that are compiled in, they can be changed.
- The loop ends early if the CPU underneath has anything else to run: [kvm_host.h L313-L316](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/include/linux/kvm_host.h#L313-L316).
- Conclusion: a wakeup from `HLT` has two prices, a small one after a short halt and a large one after a long halt, and which one comes depends on the halts before it. A measurement has to say how long the CPU had been halted.
- Conclusion: CPUs of a guest that halt for less than 200 µs again and again use the CPU underneath as if they did not halt.

**A message**, a write to the command register:

1. The sender leaves the guest. There is a short way that skips most of KVM ([svm.c L4529-L4558](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L4529-L4558), [lapic.c L2709-L2756](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/lapic.c#L2709-L2756)). If the one that left was a guest inside the guest, this way is not taken (L4541).
2. KVM sets the bit "has come" in its picture of the receiver, [lapic.c L1417-L1505](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/lapic.c#L1417-L1505).
3. What then happens depends on the receiver, [svm.c L4020-L4052](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/svm/svm.c#L4020-L4052), [kvm_main.c L3996-L4050](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/virt/kvm/kvm_main.c#L3996-L4050):

| The receiver | What happens |
|---|---|
| has halted, KVM still looks in a loop | it finds the bit. Nobody is called |
| has halted, its thread sleeps | the thread is woken by the kernel underneath |
| runs | a real message makes its CPU leave the guest, and the interrupt is put in on the way back |
| runs, and the CPU can deliver such interrupts itself (AVIC), switched on | the CPU is rung at, the guest is not left |
| is ready to run but the CPU underneath runs something else | only the bit is set. It arrives when the thread gets its turn |

Conclusions, what the cost depends on:

- whether the receiver runs, has just halted or has been halted for long
- whether the CPU can deliver the interrupt without KVM
- whether the machine underneath is itself a virtual machine. Then each leaving is handled by the lower one first and costs many times as much
- whether the kernel underneath has other things to run. Nothing limits the time until the receiver gets a turn
- a loop with `PAUSE` on a CPU that waits for an answer leaves the guest too, after a while: [memory order, "Waiting in a loop"](https://github.com/DokaDev/smp-locks/blob/main/docs/memory-order.md#waiting-in-a-loop)

How much more a machine inside a machine pays, in cycles, measured by others on an Intel CPU (DVH, table 3):

| | In a virtual machine | In one inside another |
|---|---|---|
| a call to the machine underneath and back | 1,575 | 37,733 |
| setting the timer | 2,005 | 43,359 |
| a message to a CPU that has nothing to do | 3,273 | 39,456 |

**A timer that is set to a time already past** rings at once: [lapic.c L2148-L2179](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/lapic.c#L2148-L2179). A periodic one is not allowed below 200 µs by KVM, a single one has no such limit: [lapic.c L1882-L1901](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kvm/lapic.c#L1882-L1901).

## Not answered by what was read

- Whether a real CPU ever reads a gate in parts. Intel promises nothing, AMD's text was not read, and only QEMU's source shows it.
- How long a message takes, and how long a CPU needs to leave `HLT`. No number of a manufacturer found.
- AMD's own words on all of this, above all whether the write to the command register of the x2APIC waits for earlier writes. Linux acts as if it did.
- Whether an interrupt that is being handled on a CPU of a guest delays a second one with the same number in KVM exactly as on a real CPU. Only the place where the bit is set was read.
