# smp-scheduling

Research notes: more tasks than CPUs, on several CPUs. Which CPU runs which task, and how a task that waits is put to sleep and woken, x86_64.

2027-01-02: tried in [all orders of steps](docs/all-orders.md) and in the kernel, [measured](docs/measurements.md), and mistakes put in on purpose to see what notices them.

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

## From trying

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

## Measurements

KVM on an AMD CPU, 8 CPUs of a virtual machine that runs in another one. Medians of ten boots of each kind, 60 in all. All numbers, their spread and how they were taken: [measurements.md](docs/measurements.md). "No difference" means that none was seen: not in every boot, or not larger than between two names of the same way.

**One queue or one for each CPU.** Two tasks for each of 8 CPUs work for some time and give up, again and again. The work touches no memory:

| | One queue | A queue for each CPU |
|---|---|---|
| no work at all, time from one task to the next | 2.1 to 4.1 µs, by how two CPUs are kept off one stack | 0.057 µs |
| 0.5 µs of work, part of the time that is work | 14 % | 87 % |
| 1 µs, length by chance | 45 % | 91 % |
| 1 µs, always the same | 80 %, 70 % under a second name | 91 %, no difference is called here |
| 2 µs, length by chance | 89 % | 93 % |
| 5 µs and more | no difference | |

With a length by chance one queue was still the limit with work twice as long as calculated from the time it takes to give up with one CPU. If it is always the same, also with twice, and perhaps with 4 times. Only a few lengths were tried.

**Who moves the tasks**

| | 32 tasks of 2 to 25 ms, started on one CPU, the short ones first: time until all are done, 1 is the best possible | 9 tasks that compute, 8 CPUs, turns of 1 ms: smallest part after 1 s, 100 % is equal |
|---|---|---|
| one queue | 1.34 | 99.6 % |
| a queue for each CPU, nobody moves tasks | 8.5 | 56 % |
| a CPU without work takes one | 1.46 | 56 % |
| takes half | 1.36 | not measured |
| each CPU compares after every 4 turns | 1.57 | 94 % |
| after every 5 | not measured | 97 % |
| after 2 to 6, drawn anew | not measured | 99 % |
| takes one, and compares after every 4 | 1.38 | not measured |

Between 1.34, 1.36 and 1.38 no difference was seen. With 9 tasks on 8 CPUs after every 5 was told apart neither from every 4 nor from 2 to 6. With the long tasks first the last way had 1.48 and was slower than one queue.

**Waking and moving**, with a queue for each CPU

- From the call until the woken task runs: 0.1 µs on the same CPU, 0.15 µs on one that looks for work in a loop, 15 µs on one that halted 50 µs ago, 63 µs on one that halted 5 ms ago.
- To send the message takes 5.8 µs if the other CPU halted 50 µs ago, and 12.4 µs if it halted 5 ms ago.
- On another CPU the first pass over memory that the task has written takes longer: 51 µs instead of 13 for 256 KiB, 1.6 instead of 0.09 for 4 KiB. With 1 MiB it is 1.35 times, with 4 MiB there was no difference.

**Waiting for a lock.** 10 µs of work behind it, 40 outside, one queue. Time for one turn with the lock in µs, about 10 would be the least:

| Who does not get it | 8 tasks | 32 tasks | 8 tasks on 4 real CPUs | 32 tasks on 4 real CPUs |
|---|---|---|---|---|
| sleeps at once | 16.9 | 17.0 | 22.5 | 22.2 |
| only looks in a loop | 10.9 | 42.8 | 15.8 | 50.4 |
| looks for half a switch, then sleeps | 16.7 | 17.5 | 22.6 | 22.0 |
| looks if nobody else does, otherwise sleeps | 12.5 | 12.2 | 14.6 | 14.5 |

The last one has a price: with 32 tasks the longest wait was as long as the whole block, 5.6 ms, instead of 3.6 ms with sleeping at once, the task with the fewest turns had 61 % of an equal part instead of 81, and the waiting took 16.5 % of the CPU time instead of 10.9.

Given back, 32 tasks that sleep at once, one queue:

| | Longest wait, 10 µs behind the lock | One turn, 1 µs behind the lock |
|---|---|---|
| free for anybody | 3.6 ms | 2.6 µs |
| free, but handed over to one that was woken in vain | 1.1 ms | 2.9 µs |
| always handed to the next one | 0.75 ms | 3.2 µs |

With 10 and 100 µs behind the lock a turn took at most 1.1 times as long as with a free one. With 8 more tasks that never want the lock, compute and give up every 20 µs, always handing over took 1.4 times as long as a free lock with one queue on 8 real CPUs, and 1.7 times with own ones. On 4 real CPUs and with own queues it was 10 to 38 times: 0.24 to 1.0 ms for one turn in the single boots, where one queue had 45 µs by the median. Handing over after one wakeup in vain was not measured there.

**What follows**, as far as it was tried

- One queue: with 8 real CPUs, two tasks for each and work that touches no memory it was enough from 5 µs at a time on. None of the others that were tried shared as equally. With it a task often goes on on another CPU, and after that the first pass over 256 KiB alone takes 38 µs more. So with memory the limit can lie elsewhere. That was not measured, and neither was the limit with fewer real CPUs.
- A queue for each CPU: if the tasks compute to the end, taking alone leaves the parts as unequal as not moving at all. Comparing from time to time brought the smallest one to 94 to 99 % with 9 tasks on 8 CPUs and to 86 to 99 % with 3 on 2, after 2 to 6 turns nearer than after every 4. For 32 tasks of different length that were all started on one CPU no difference was seen between taking half and one queue. Taking half and comparing were not tried together.
- Waiting for a lock: with 16 and 32 tasks on 8 CPUs it was the quickest that one looks and the others sleep, and the slowest that all only look. With up to 8 tasks on 8 real CPUs only looking was as quick or quicker.
- Giving it back: always handing over was by far the slowest on 4 real CPUs with own queues and tasks that compute. By the code all then wait for one certain task, and that may be in the queue of a CPU that does not run. Free, and handed over after one wakeup in vain, had a third of the longest wait of a free one on 8 real CPUs. By the code the same can happen to it, but only after a wakeup in vain. Together with one that looks it was not tried.

## Open

- What it is like without a virtual machine, above all waking a CPU that has halted.
- How long a CPU should look for work in a loop before it halts.
- One queue against own queues with work that touches memory. Moving a task and sharing the tasks were measured one by one only.
- To which CPU a woken task should go: where it ran last, to the one that wakes it or to one that has nothing to do. All three were tried for being right, but no times were compared.
- Why a message arrives later at a CPU that computes than at one that halted 50 µs ago, and the other points under [Not explained](docs/measurements.md#not-explained).
- More than 8 CPUs.

## To repeat

Needs podman and make, and the submodules: `git submodule update --init`. `make check` runs the tests and builds every run of the kernel, `make boot` starts them in QEMU, first without KVM and then with it. `make measure` takes the times of one series, `make measure SERIES=2` those of the second one some hours later, each in about half an hour and with nothing else running.

GPL-2.0-or-later.
