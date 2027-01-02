<!-- SPDX-License-Identifier: GPL-2.0-or-later -->
# Papers on sharing tasks between CPUs, on waiting and on waking

Retrieved 2027-01-01. Read means: the sections named here. Numbers are those of the papers, on their machines. Nothing here was tried. "Conclusion:" marks what a paper does not say itself. Papers on the locks themselves are in the notes on [locks](https://github.com/DokaDev/smp-locks/blob/main/docs/papers.md).

| Paper | Read |
|---|---|
| [Blasgen, Gray, Mitoma, Price 1979](https://jimgray.azurewebsites.net/papers/Convoy%20Phenomenon%20RJ%202516.pdf), The Convoy Phenomenon | yes, without the table of the three locks, which cannot be read in the scan |
| Ousterhout 1982, Scheduling Techniques for Concurrent Systems | no, no copy was found. Only as cited by Karlin and others |
| [Karlin, Li, Manasse, Owicki 1991](https://www.cs.princeton.edu/techreports/1991/319.pdf), Empirical Studies of Competitive Spinning for Shared-Memory Multiprocessors | the report of March 1991, not the later print. In part: without § 2.5 and most of § 3 |
| [Squillante and Lazowska 1993](https://doi.org/10.1109/71.207589), Using Processor-Cache Affinity Information in Shared-Memory Multiprocessor Scheduling | no, no copy could be fetched. Only as cited by Torrellas and others |
| [Anderson, Lazowska, Levy 1989](https://homes.cs.washington.edu/~tom/pubs/thread89.html), The Performance Implications of Thread Management Alternatives for Shared-Memory Multiprocessors | only the abstract on the author's page, the paper could not be fetched |
| [Dandamudi, report TR-95-21](https://carleton.ca/scs/wp-content/uploads/sites/260/TR-95-21.pdf), Reducing Contention for Run Queue in Shared-Memory Multiprocessor Systems | § 1 to § 4.3 |
| [Torrellas, Tucker, Gupta 1995](https://courses.grainger.illinois.edu/CS533/sp2023/reading_list/10e.pdf), Evaluating the Performance of Cache-Affinity Scheduling in Shared-Memory Multiprocessors | in part: § 1 to § 5.2, the beginning of § 5.3, § 6. The copy has no date, the year is from a citation |
| [Arora, Blumofe, Plaxton 1998](https://people.cs.umass.edu/~emery/classes/cmpsci691s-fall2004/papers/arora98thread.pdf), Thread Scheduling for Multiprogrammed Multiprocessors | § 1, the beginning of § 2, § 3.1, § 5, § 6. Not the proofs |
| [Blumofe and Leiserson 1999](https://cs.utexas.edu/~venkatar/sys_perf_analysis/ws_theory.pdf), Scheduling Multithreaded Computations by Work Stealing | § 1, § 4 without the proofs, § 7 |
| [Kravetz, Franke, Nagar, Ravindran 2001](https://www.kernel.org/doc/ols/2001/elss.pdf), Enhancing Linux Scheduler Scalability | yes. The section with the results is missing in this copy |
| [Franke, Russell, Kirkwood 2002](https://www.kernel.org/doc/ols/2002/ols2002-pages-479-495.pdf), Fuss, Futexes and Furwocks | yes, without the earlier designs in § 3 |
| [Chase and Lev 2005](https://www.dre.vanderbilt.edu/~schmidt/PDF/work-stealing-dequeue.pdf), Dynamic Circular Work-Stealing Deque | § 1, § 2.1, § 5, § 6 |
| [Drepper 2011](https://www.akkadia.org/drepper/futex.pdf), Futexes Are Tricky | § 1 to § 8 |
| [Lê, Pop, Cohen, Zappa Nardelli 2013](https://fzn.fr/readings/ppopp13.pdf), Correct and Efficient Work-Stealing for Weak Memory Models | § 1, § 2, § 5, § 6. Not the proof |
| [Ding, Gibbons, Kozuch, Shan 2014](https://cs.hofstra.edu/~jshan/papers/gleaner.pdf), Gleaner: Mitigating the Blocked-Waiter Wakeup Problem for Virtualized Multicore Applications | § 1 to § 4, parts of § 5 and § 7 |
| [Lozi and others 2016](https://people.ece.ubc.ca/sasha/papers/eurosys16-final29.pdf), The Linux Scheduler: a Decade of Wasted Cores | yes, without § 4.2 and § 6 |
| [Prekas, Kogias, Bugnion 2017](https://marioskogias.github.io/docs/zygos.pdf), ZygOS: Achieving Low Tail Latency for Microsecond-scale Networked Tasks | § 2.3, § 3.2, § 3.4, § 4.1, § 4.2, § 4.4, § 4.5, § 6, § 7 |
| Bouron and others 2018, The Battle of the Schedulers: FreeBSD ULE vs. Linux CFS | no, the site asks for a login |

## One queue, or one for each CPU

**One queue shares best, as long as its lock costs nothing.** Dandamudi and Prekas and others both show that by calculation or simulation, for tasks that come at random times, are put into a fixed queue and are not taken from there:

- With a queue for each CPU some CPUs have nothing to do while tasks wait elsewhere. That gets worse with the load, and with tasks that run for very different times (Dandamudi § 2, Prekas and others § 2.3).
- When the one queue becomes the limit (Dandamudi § 2, table 1): if an access to it takes more than 1/(2P − 1) of the time a task runs, with P CPUs. That is 6.7 % for 8 CPUs, 3.2 % for 16, 0.8 % for 64. It holds for tasks that run to their end. With turns the limit comes earlier, because each cut off task goes back into the queue.

**What was measured** by Prekas and others: 16 logical CPUs, requests from a network, a database with 33 µs for each request on average (§ 6.3, table 1). The time is the one that 99 of 100 requests stay below.

| | Requests per second with at most 1000 µs | Time at 75 % of that load |
|---|---|---|
| Linux | 211 000 | 335 µs |
| a queue for each CPU, nothing is taken | 267 000 | 530 µs |
| a queue for each CPU, who has nothing takes from others | 344 000 | 279 µs |

- The second and the third are systems of the same kind, without the network code of Linux. So the two lines can be compared with each other, and Linux only with care.
- Linux by itself, with all CPUs at one set of connections or each at its own: with long enough requests the first carried more load within the same time limit (§ 3.4, figure 3).
- At most a third of the requests were taken by another CPU, at medium load. With little load and with full load almost none (§ 6.1, figure 8).
- With messages between CPUs it was more, and the longest times became shorter. They need the message because what has arrived at a busy CPU is not in its queue yet (§ 4.5). Conclusion: where the one who wakes puts the task into the queue itself, this reason does not exist.

**Linux 2.4** had one queue, and went through all of it with the lock held. Kravetz and others 2001:

- They cite a measurement with 32 CPUs in which the lock of the queue was contended in up to 75 % (§ 1).
- A queue sorted by importance, still one lock: better with many tasks, not enough with more CPUs, and worse than before with few tasks (§ 5).
- A queue for each CPU, each choice still compares with the best of all others: better in their tests. The numbers are missing in the copy. The [page of the project](https://lse.sourceforge.net/scheduling/mq1.html), of which only the section on limits was read, says itself that looking at all CPUs each time will not go on working with more of them.
- A queue for each CPU without looking at the others: the lengths ran far apart while a kernel was built on 4 CPUs (§ 4, figure 1).

Anderson and others 1989 say in their abstract that data for each CPU raises the throughput, and in some cases saves the lock.

Conclusion: no measurement was found that changes only the number of queues and leaves all else as it was. A fixed queue against a shared one was measured by Torrellas and others, [below](#staying-where-the-cache-is).

## Sleep at once, or look in a loop first

- Ousterhout 1982, as Karlin and others give it (§ 6): a task should not sleep if the lock comes free in less time than a switch takes. His system looked in a loop for a fixed time first, which the user set.
- Karlin and others 1991 name two cases that need no thought (§ 1): if no other task is ready, sleeping gains nothing. If the holder itself waits for a CPU, looking in a loop gains nothing.
- For the rest: **who looks for as long as a switch takes, and then sleeps, never pays more than twice what the best choice would have cost** (§ 2.4). No deterministic rule can promise less (§ 2.1).

**What was measured**: seven CPUs, an operating system and four programs, a switch of 200 µs.

| Cost of waiting, 1 = always the best choice (table 1) | Lowest and highest of nine runs |
|---|---|
| sleep at once | 1.6 to 7.2 |
| only look in a loop | 1.3 to 3.5 |
| loop for one switch, then sleep | 1.2 to 1.8 |
| loop for half a switch, then sleep | 1.3 to 1.5 |
| loop as long as the last three waits suggest, then sleep | 1.2 to 1.4 |

- These are calculated from waits that were recorded. Two programs were also timed, against sleeping at once (tables 3 and 4). One with as many tasks as CPUs: looping only 21.5 % less time, one switch 24.0 % less, half a switch 13.5 % less. One with a large number of tasks, of which now many and now few are ready: looping only 24.4 % **more** time, one switch 15.0 % less, half a switch 11.9 % less, with memory of earlier waits 30 to 32 % less.
- The calculation puts half a switch before a whole one in seven of nine runs. In both programs that were timed the whole one was faster. The second program also saved more time than all its switches should have taken, for which the authors only have a guess (§ 5).
- Most waits are short and some very long, and locks differ. They conclude that no fixed time is good for all (§ 7).

Blasgen and others 1979 had tried looping until the turn is over: 75 % more time in one series of experiments. Giving up the CPU between two looks: 20 % more. That was worse than what it was meant to cure ("Possible solutions"). The number of CPUs is not given. For several CPUs they propose a short loop, and then sleep.

## In order, or free for anybody

**The convoy**, Blasgen and others 1979:

1. A task loses its CPU while it holds a lock that everybody wants often. All others run until they want the lock, and sleep in a line.
2. The holder comes back and gives the lock to the first in the line. That one is not running yet, so the lock is held by a task that sleeps.
3. The old holder soon wants the lock again and goes to the end of the line.

From then on each turn costs a switch. The line does not go away by itself: "This is a stable phenomenon". The cause they name is the order of arrival.

- Remedy: the lock is marked free, **and then** the sleepers are woken. Who runs takes it. They wake all. Gawlick, whom they cite, wakes only the first. They find both acceptable.
- Result in their database: waits for the three most wanted locks became ten times fewer, from 92 % of all waits to 40 %. But what they did also includes splitting locks and sharing them, so this is not the effect of the remedy alone.
- The price: somebody could wait for good, "in theory".

Franke and others 2002 name the same choice (§ 2): in order there are convoys, waking all makes all run for one lock, waking one and leaving the lock free lets the old holder take it again. They built both for Linux: "free", and "handed over" for a task that wants to let others go first (§ 3.1.4).

**What was measured**, two CPUs, one lock, 10 µs for each round, 0 to 9 µs of them outside the lock (§ 4.1, tables 1 and 2). Conclusion from both tables, turns with the lock left free, divided by turns with the lock handed over, without a loop before sleeping:

| Tasks | Free against handed over |
|---|---|
| 2 | 1.1 to 1.3 times as many turns |
| 3 | 1.6 to 2.1 |
| 4 | 1.7 to 2.4 |
| 100 | 2.0 to 2.2 |
| 1000 | 2.0 to 2.6 |

- With 3 and 4 tasks handing over was slower in seven of eight cases than a lock for which every step is a call into the kernel.
- With 100 tasks that mostly work outside the lock, the last holder got a free lock again at once in 21 % of the cases, at most 575 times in a row. Handed over: practically never. Over a whole run the authors saw no task left behind.
- Looping for 3 µs before sleeping helped most where two tasks shared a lock for half of the time: 86 % instead of 18 % more turns than the lock in the kernel, if left free.

The authors of 1979 ask that the CPU is never taken from the holder of such a lock. Conclusion: for a lock that is also held while its holder sleeps, that does not help.

## Sleeping at a word in memory

Franke and others 2002, for programs on Linux. A lock is a word. Who finds it free or leaves it with nobody waiting never enters the kernel.

- The first form let the kernel change the word. That did not fit what else programs wait for. The second form knows nothing of locks (§ 3.1.3): a task hands over the value it has seen. **The kernel puts it into the list first, then reads the word, and sends it back if the value is no longer the same.** That is the same order as in [wakeups.md](wakeups.md#note-first-look-again).
- One task alone, lock and unlock without any work: 85 to 88 % of the rounds without a lock, against 25 % if every step is a call into the kernel (§ 4.1).

Drepper 2011, what goes wrong in the lock built on it:

- **Each who waits adds one to the word.** Then two that come at the same moment keep each other from sleeping: each finds that the value has changed, adds one, and tries again. It looks like slowness, not like an error. One program on four CPUs ran eight to ten times as fast without it (§ 4).
- Three values are enough: free, held, held and perhaps somebody sleeps (§ 5). Who was woken has to take the lock with the third value, because it does not know whether others still sleep. The price is a needless wakeup at times.
- **Waking all** sends all to the same line of the cache, and all but one sleep again. Linux can move the others to the list of the lock instead, where they are woken one at a time (§ 8). No numbers are given.
- A woken task can be running before the call that woke it has returned (§ 2).

## CPUs with nothing to do while tasks wait

Lozi and others 2016, a machine with 64 CPUs in 8 groups, each group with memory of its own. Linux left CPUs idle, sometimes for seconds, while others had two tasks and more. Four causes (§ 3, table 4):

| Cause | Since | What it cost at most there |
|---|---|---|
| Queues are compared by the **average** load of a group. One heavy task in a group hides that its other CPUs have nothing to do | 2.6.38 | a program ran 13 times as fast after the repair, building a kernel took 13 % less time |
| The groups were put together as seen from the first CPU. For a program fixed to two groups that are far from each other, these were then never compared | 3.9 | 27 times |
| **A woken task only looks for a CPU near the one that wakes it**, and waits there, although CPUs elsewhere are idle | 2.6.32 | a database took 13 % less time after the repair, one of its requests 22 % |
| After a CPU was switched off and on again, nothing was balanced between groups any more: a call had been lost when code was moved | 3.19 | 138 times |

- The last one costs more than the number of lost CPUs explains, because tasks loop at locks whose holder is not running (§ 3.4).
- Their repair for the third: the CPU it ran on last, if idle. Otherwise the one that has been idle for longest. Otherwise as before (§ 3.3).
- **Ordinary tests do not show any of this.** Nothing crashes, the idle times are short and move around (§ 3.5). Their check looks once a second whether a CPU is idle while another one has two tasks or more, of which it could take one. If so, it watches for 100 ms whether that mends itself, because for a moment it is allowed. Less than 0.5 % of the time with 10,000 tasks (§ 4.1).
- The first was still there in 4.3 (§ 3.5). Whether Linux of today does any of this was not looked up.

Conclusion: the rule that no CPU may have nothing to do while a task waits can be checked from outside, but only with a time after which it counts as broken. Where all CPUs are treated alike there are no groups, and the first two causes fall away. The third does not: a woken task can still be put behind a busy CPU.

## Taking work from another CPU

- The idea is older than the papers here. Blumofe and Leiserson name Burton and Sleep 1981, and Halstead 1984 (§ 1).
- **Why take rather than hand out**: as long as all have work, nothing moves. Who hands out always moves something (§ 1).
- Their rules (§ 4): each CPU has a list with two ends. It puts on and takes off at the bottom, others take from the top, where the oldest lies. Who has nothing picks another CPU at random, and again if that one has nothing either.
- What they prove: the time expected is at most the work divided by the number of CPUs, plus a constant times the longest chain of steps that depend on each other. Conclusion: that holds for one calculation that splits itself up, not for tasks that belong to different programs, are cut off by a timer and sleep.
- Arora and others 1998 prove the same for a program that does not always have all CPUs, because something else runs as well (§ 1). For that nobody may hold a lock when the CPU is taken from him, and who finds nothing gives up the CPU before he tries again. If one of the two is left out, it becomes much slower as soon as there are fewer CPUs than workers. That was measured in another paper, which was not read.
- **Without a lock**, Chase and Lev 2005: an array used in a circle that is replaced by a larger one when it is full, and two counters. The upper one only grows, so it needs no second number against ABA (§ 2). Taking from another CPU is one compare and exchange. The owner needs one only for the last element (so Lê and others § 2). About as fast as the form of Arora and others with a fixed array, 16 CPUs, and that one sometimes overflowed (§ 5).

**Its orders**, Lê and others 2013 (§ 2, figure 1):

| Step | Order |
|---|---|
| the owner puts one on | the element, then a release fence, then the lower counter |
| the owner takes one off | writes the lower counter, then a **full fence**, then reads the upper one |
| another one takes | reads the upper counter, then a **full fence**, then reads the lower one |
| the last element, and each taking by another one | compare and exchange of the upper counter, sequentially consistent |

- Without the two fences both can go by old values and take the same element (§ 2.1, § 5). Conclusion: what the owner does, a write and then a read of something else, is what x86 can turn round, as in the [lost wakeup](wakeups.md#the-lost-wakeup).
- On x86 one `MFENCE` at the owner is enough (§ 2). It is what the owner pays most for: at best a little more than half of the speed without any order at all (§ 6.1). Compared with everything sequentially consistent at least 1.5 times as fast while others take seldom.

**What was found later**, although the paper contains a proof:

- The form in figure 1 uses counters without a sign. If both begin at 0 and the owner takes from the empty list, 0 − 1 becomes the largest number, and the list looks as if it held that many: [an article of 2022](https://wingolog.org/archives/2022/10/03/on-correct-and-efficient-work-stealing-for-weak-memory-models). It can be seen in the figure. The paper of 2005 does not have this.
- In the form for ARM the element can be read too early, because a fence stands one line too late. Found by trying all orders with one to three CPUs: [Colvin and Smith 2018](https://arxiv.org/pdf/1802.04406) § 4.1. Conclusion: not on x86, where reads stay in order.

Conclusion: this list serves an owner that goes on with what came **last**. If the one that has waited longest is to run next, the owner takes from the same end as all others, and every taking is the contested case. Then the list has no advantage over a queue with a lock.

## Staying where the cache is

- Squillante and Lazowska 1993: according to Torrellas and others (§ 1) calculated with simple models, with large gains, not measured on a system.
- Torrellas and others measured: 4 CPUs, one queue for all, turns of 30 ms. Two small additions to the priority: for a task that ran on this CPU last, and for the one that has just run (§ 4).

| Against the queue without that (table V) | Misses | Time |
|---|---|---|
| a light preference | 7 to 36 % fewer | 10.3 % less to 0.5 % more |
| a strong one | 8 to 39 % fewer | 1.2 to 7.0 % less |
| each task fixed to a CPU | 15.7 % fewer to 17.4 % more | 1.1 % less to **75.7 % more** |

- **Fixed is slower because CPUs have nothing to do**: 29 to 54 % of the time for the four loads with many tasks that sleep, against 4 to 21 % before (§ 5.2).
- The 10.3 % are an average over the programs of one load, which as a whole ended 5 % earlier (§ 5.1).
- Why it brings so little: loading the cache again took 3 ms for the program that had most to load, and the turn was 30 ms (§ 3.1.2). Turns of 10 ms: 4 to 17 % more time (§ 5.3).
- What gains: tasks that use much of what they had loaded, run briefly, seldom sleep, and have others in between that fill the cache (§ 3.3).
- A trap: who fails to get a lock and gives up the CPU is preferred and chosen again at once. They had to forbid that. Two that wait can still alternate on a CPU while the holder waits for the CPU it prefers (§ 5.1).
- The authors expect more from larger caches and slower memory (§ 6). Conclusion: caches are much larger today, so these numbers do not carry over. What a move costs has to be measured.

## In a virtual machine

- A holder that loses its CPU to the machine underneath: in the notes on [locks](https://github.com/DokaDev/smp-locks/blob/main/docs/papers.md#the-holder-loses-its-cpu).
- **Waking, too**: Ding and others 2014, 16 CPUs, KVM with Linux 3.9.4. Time until a task that sleeps at a lock runs again (§ 3.1, table 2):

| The woken task is | Without a virtual machine | In one |
|---|---|---|
| on the same CPU | 4 µs | 6 µs |
| on another one that looks in a loop | 8 µs | 17 µs |
| on another one that has halted | 8 µs | 37 µs |
| the same, and something else wants the CPUs | 17 µs | more than 96 µs |

- **A lock that is handed over to a task whose CPU is not running**: nothing was found for locks that let tasks sleep, neither with one queue nor with a queue for each CPU. What comes near is in the table at the end of this section.
- The more often a CPU of the guest halts, the more the program loses. One program took 13 % longer alone in the machine, and 1660 % longer next to a second machine (§ 3.2).
- Their remedy: a short time without work is spent in a loop, a long one is avoided by putting the tasks on **fewer** CPUs, so that the others stay halted (§ 4, § 5). Two collections of programs took 20 % and 17 % longer on average than without a virtual machine, instead of 55 % and 30 % (§ 7.1).
- Conclusion: that is the opposite of what Lozi and others want, an idle CPU for each task that waits. They measured without a virtual machine, where waking costs less.
- Conclusion: KVM of today looks in a loop itself before it lets a halted CPU go, see [wakeups.md](wakeups.md#in-a-virtual-machine). So these numbers do not carry over either.

Near to a lock that is handed over while CPUs are taken away:

| Source | Says | Number |
|---|---|---|
| Ding and others 2014, § 3.1, table 2 | waking a task on another CPU that has halted, while something else wants the CPUs. Not about handing over | 17 µs without, more than 96 µs in a virtual machine |
| Linux, [paravirt-spinlocks.c L15-L19](https://github.com/torvalds/linux/blob/a79543c10b2022bbe6bc557a4c2f945f3b959e9e/arch/x86/kernel/paravirt-spinlocks.c#L15-L19) | in a virtual machine the lock with an order is replaced, "because fair locks have horrible lock 'holder' preemption issues". Locks that loop | none |
| Mellor-Crummey and Scott 1991, § 4.3. Not read for this, by the notes on [locks](https://github.com/DokaDev/smp-locks/blob/main/docs/papers.md#the-holder-loses-its-cpu) | order of arrival wastes CPU time if those who wait can lose their CPU. Locks that loop | none noted there |
| [Measurements of these locks](https://github.com/DokaDev/smp-locks/blob/main/docs/measurements.md#fewer-real-cpus), not a paper | three locks with an order, 8 CPUs on 4 real ones instead of 8. Locks that loop | 13 to 130 times as long for one turn |
| Franke and others 2002, § 4.1 | free against handed over, two CPUs, no virtual machine. Another cause: each turn costs a wakeup | 1.1 to 2.6 times as many turns if free |

Conclusion, from the code here and not from a source: handed over means that one certain task is next. With a queue for each CPU it lies in that of one certain CPU, and if all CPUs have work no other one takes it from there. If the machine underneath does not run that CPU, all who want the lock wait. Not measured yet.
