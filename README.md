# smp-scheduling

Research notes: more tasks than CPUs, on several CPUs. Which CPU runs which task, and how a task that waits is put to sleep and woken, x86_64.

2027-01-01: begun. Most tries are done, no times have been measured yet.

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

## From the tries so far

Commit 1e4301a, 14 boots without KVM and 13 with it, with 1 to 8 CPUs, one computer. Counted, not measured: nothing here says what is faster. The times below are shares and not costs.

**A wakeup that is lost**

| | Right | Wrong |
|---|---|---|
| A task looks, and notes that it sleeps | notes first and looks again, or both behind one lock: none lost in 10,000 rounds of each pair of tasks | looks first: 3 lost after 7 to 136 rounds |
| A CPU looks for a task, and notes that it halts | notes before the last look: none lost in 10,000 rounds | notes after it: 3 lost after 93 to 1,319 rounds |
| A CPU turns interrupts on, and halts | in one step: none lost in 10,000 rounds | one after the other: 3 lost after 27 to 273 rounds |

A try ends when it has lost 3 or a few more.

**Two CPUs on one stack.** If nobody waits until a CPU has left the stack of a task, another CPU was on it too, 3 times or more within 14 to 1,438 turns. Four ways prevent it: the CPU that leaves puts the task back itself, others pass the task over, they wait for it, or the lock of the queue is held until then. To see it not only by chance, the first CPU was stopped at each instruction while another one tried to take the task:

| | Without protection | With each of the four ways |
|---|---|---|
| gives up | two CPUs on the stack 461 and 473 times, at 604 and 640 places | never, at 595 to 708 places |
| sleeps | 154 and 157 times, at 437 places | never, at 435 to 476 places |

Without protection it was tried without KVM only, the four ways with both.

**A turn that is over before its task runs.** A turn begins when a CPU picks the task. Then the CPU can still have to wait, for the lock of the queue or for the CPU that leaves the stack. 8 CPUs, turns of 50 µs, commit b51529d, 4 boots without KVM:

| A task whose stack another CPU is still on | Timer set to a time that had passed | In a row, at most |
|---|---|---|
| is put back by that CPU | 3.6 % | 3 |
| is passed over | 4.7 % | 3 |
| is waited for | 7.3 % | 20 |
| is behind the lock of the queue | 26.8 % | 13 |

In the last two each CPU waits for one that came too late itself, up to 8 in a chain. One boot with KVM was ended by the kernel after 31 in a row; that it had this cause is a conclusion, as the chain never got so long without KVM. Since 6f417ea a CPU to which it happens twice in a row gives the task a whole turn from the moment in which it can run. In the same tries that left 2 to 4 in a row, and in all boots of that commit 6 at most without KVM and 12 with it (27 boots). Single ones stay: 20.8 % in the last way.

**9 tasks that compute, 8 CPUs, 50 ms.** Equal parts would be 44.4 ms. One boot each, the first row from another one than the rest. In a second boot of each kind the smallest part was up to 1.6 ms away from this with KVM, and up to 7.3 ms without it:

| | Least and most with KVM | without KVM | Moved, with KVM |
|---|---|---|---|
| one queue | 44.1, 45.0 ms | 38.8, 48.0 ms | 592 |
| a queue for each CPU, nobody moves tasks | 24.9, 50.1 | 23.9, 50.2 | 0 |
| a CPU without work takes one | 24.7, 50.1 | 17.8, 50.3 | 1 |
| each CPU compares from time to time | 39.6, 46.6 | 42.2, 47.1 | 170 |
| both | 41.7, 45.9 | 41.4, 47.6 | 156 |

Taking alone does not make the parts equal if all tasks compute until the end: no CPU runs out of work before that, so one task at most is taken, and two share one CPU nearly all the time. Tasks that sleep or end earlier were not looked at here.

**A lock that lets tasks sleep.** Tasks add to a number that is read and written in two steps, and 1 of 32 additions sleeps or loses its CPU on purpose between the two. With 32 tasks, of which as many as there are CPUs only work, on 1 to 8 CPUs, commit b51529d, 5 boots without KVM and 5 with it. Behind the lock none was lost, without it 2,581 to 3,040 of about 3,190:

| Given back | Sleeps for one turn, mean | at most | Turns of others while one waits, at most |
|---|---|---|---|
| handed to the next one | 0.99 to 1.00 | 1 | 30 |
| free, but handed over to one that was woken in vain | 0.69 to 0.97 | 2 | 173 |
| free for anybody | 0.43 to 0.87 | 104 | 3,069 |

Looking in a loop first and sleeping after 200 µs, while the holder of the lock sleeps: whoever can see that the holder does not run looks once and sleeps, otherwise it looks 970 to 1,020 times without KVM and 5,800 to 8,000 times with it.

What is to be tried and how: [plan.md](docs/plan.md). The library in all orders of steps, how far that goes and what stays open: [all-orders.md](docs/all-orders.md). Mistakes put in on purpose, and who noticed them: [in the library](docs/mistakes.md), [in the kernel](docs/mistakes-kernel.md), [in the part that measures](docs/mistakes-measuring.md).

GPL-2.0-or-later.
