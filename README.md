# smp-scheduling

Research notes: more tasks than CPUs, on several CPUs. Which CPU runs which task, and how a task that waits is put to sleep and woken, x86_64.

2027-01-01: begun, no results yet.

## Questions

- One queue of ready tasks for all CPUs, or one for each? What does the single one take when 8 CPUs want it, and with several, how long do tasks wait in one while another CPU has nothing to do?
- Who moves tasks from one queue to another: whoever wakes a task, a CPU that has run out of work, or all of them from time to time? One task or several at once?
- 3 tasks on 2 CPUs, 9 on 8: how equal are their shares, and after which time?
- A task is woken. Does it go where it ran last, to the CPU that wakes it, or to one that has nothing to do? What does it lose if its data lies in the cache of another CPU?
- How does a CPU that has halted learn that there is work? What does a message take, when can it be left out, and what does it take to look at a word in a loop instead?
- A task looks, finds nothing and goes to sleep. What has to be kept so that a wakeup in between is not lost?
- A task is woken by another CPU while the one it ran on is still saving its registers. What goes wrong, and what prevents it?
- Waiting for a lock: in a loop, asleep, or first one and then the other? From which length of work on is sleeping better, and what if the machine has fewer real CPUs than it shows?
- A lock is given back while others sleep for it. Is it handed to the next one, or may anybody take it?

Not looked at: priorities and deadlines, saving power, CPUs that share a cache in groups, more than one memory node, programs outside the kernel, waiting for devices, other architectures.

## Known before the start

- From [smp-locks](https://github.com/DokaDev/smp-locks): with 8 CPUs that want one lock for short work, a turn takes 36 to 184 ns, depending on the lock. With a part for each CPU a counter was 51 times faster, one page at a time 31 times. Locks that keep the order take more than 100 times as long if there are 4 real CPUs for 8 and the work is short.
- From there too: the clocks of two CPUs can differ by some hundred steps, once it was 23,200. With KVM a host may set the clock of a CPU anew after each halt, so a comparison from before a halt says nothing about the time after it: [clocks.md](docs/clocks.md).
- From [context-switching](https://github.com/DokaDev/context-switching), on one CPU: a task that gives up by a call costs 23 ns, a tick of the timer 33 to 36 µs until the next task runs. Three quarters of that are the way out of the virtual machine and back.
- Turning interrupts on and halting are one step only if interrupts were off before and nothing stands between them.
- With 1 MiB for each of 8 tasks that take turns on one CPU, a turn begins with up to 0.94 ms of loading the caches again.

What is to be tried and how: [plan.md](docs/plan.md). Mistakes put into the library, and who noticed them: [mistakes.md](docs/mistakes.md).

GPL-2.0-or-later.
