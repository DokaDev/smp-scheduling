# All orders of steps

2027-01-02, commit 4ccb653. The library in the explorer of smp-locks. How that one works, its two memories, and how far it is right itself: [all-orders.md](https://github.com/DokaDev/smp-locks/blob/main/docs/all-orders.md) there.

"Right" means: right in all orders. "Both" means: with the memory of x86 and by the rules of the language. What was calculated or only read is called so.

`make check-library` runs 237 parts of it: 232 cases, the weaker orders, and the tries of the explorer itself. 83 larger cases do not belong to it. They ran one by one. The cases that stay open, and three that need more than 2 GiB, ran on earlier commits. Nothing that they use has changed in the library since.

## What is added here

A few CPUs run tasks as a kernel would, without one.

- **Task:** a list of steps, such as give up, sleep, wake another one, take a lock. Its registers are one word, the number of the next step. A CPU writes it when it leaves the task, and reads it when it goes on with one. Two CPUs on one stack are two accesses to this word that nothing orders, and the search reports that.
- **Halting:** a CPU without work waits for a message. If none comes and nobody else can go on, the search reports that too. A lost wakeup and a message that was not sent show up this way.
- **Messages:** one word for each CPU. Two messages that are not taken in between are one.
- **Timer:** a CPU that has halted and has set its timer goes on at once. Its clock goes to that time. Each CPU has its own clock.
- **Start:** either from the beginning, or later to save orders: some tasks are asleep, some CPUs have halted, one runs the last task. Or one task has a lock, the others sleep for it, and one comes.

A case has 2 or 3 CPUs and 2 or 3 tasks. Four have 4 tasks on 2 CPUs. The explorer holds 32 words that have orders and 40 that have none. The 40 were 32 until these cases needed more.

Not in it:

- Registers and stacks. That the switch keeps them only the kernel can show.
- Interrupts on a CPU that runs a task. Only the timer of a CPU that has halted is there.
- Time. How long a task waits, how equal the shares are and when a CPU compares the queues are left to the simulation and to the kernel.
- The locks that the kernel uses. They were tried in smp-locks, and a simpler one stands here in their place.

## How far

"Usual" are the cases in `make check-library`, "large" the others.

| Group | What is tried | Usual | Large |
|---|---|---|---|
| one queue, in four ways to leave a stack | tasks give up, sleep, wake each other, and a number is used again. A task keeps its CPU until another one has run, so no CPU may stay halted | 50 both | 19 both |
| fixed | the same, as far as it is meant to be right there | 9 both | 1 both |
| taking, in seven ways | the same, and a CPU takes one task, half of them or the newest from another queue. Woken where it ran, where it is woken, or on a CPU that has halted | 13 both, 66 x86 | 11 both, 27 x86 |
| evening out, in three ways, one of them with taking | the same | 28 x86 | 16 x86 |
| locks that let sleep, counts, waiting for an end or a time | 2 to 4 tasks with one queue. The lock is given back in the three ways. A task loops first while the holder runs. A task takes the lock as soon as it is free, also if others sleep for it | 27 both | 5 both, 1 x86 |
| lists of those who wait | three ways to note and look, one of them with two tasks that wait, and waiting for a thing behind a lock | 3 both | 3 both |
| small ones for the orders of memory | switching, waking, ending and halting, each in the smallest case in which its orders are needed | 15 both | |

All of them are right: 211 usual and 83 large ones, 156 with both memories and 138 with x86.

5 more run by chance, 4,000 orders with each memory from a fixed seed, all right. 3 of them because there are too many orders, 2 with evening out because of the rules of the language, see below.

3 CPUs, and one wakes the next: for four ways with taking this case is too large, and two smaller ones stand in for it. In both a CPU takes a task from the queue of another one while the task is still being woken. In one of them the CPU that wakes, the one that takes and the one that has the queue are never three. In the other one they can be, unless the task goes to the CPU that wakes it. Both were found by a search for that moment. Whether the large case has it is not known.

## A lock that is taken before those who wait

A task that does not wait takes the lock as soon as it is free, and leaves the note that others wait. 2 CPUs: one task has the lock, one or two sleep for it, one comes like that. Right in all three ways of giving back, with both memories.

- If the lock is always handed over, it is never free while somebody waits. So that task gets it only when nobody waits.
- If it is handed over after one wakeup in vain, it is free only as long as nobody waits for the second time. By reading, and in the comparison with the rules, one step after the other: nobody is woken more than twice, and from when a task waits again at most all but two come before it, each once.
- If the task takes the note away with the lock, a sleeper is never woken. With a lock that is left free this comes up with one sleeper. With one that is handed over after one wakeup in vain it takes two: a single one has been woken already, and makes the note again itself.

## Every order is needed

22 places in the library have an order stronger than the weakest. 19 of them were made weaker by one step, one at a time. Two of these have two weaker ones, so there are 21 tries. By the rules of the language each one goes wrong:

| Order | Tries | What goes wrong |
|---|---|---|
| acquire, release, or both | 18 | two accesses to the same thing that nothing orders |
| the three fences: before the last look of a CPU that halts, after a task is put into a queue, after several are | 3 | a task is ready, and the CPU that could run it has halted. With x86 too |

The 18 were not tried with x86.

Not made weaker:

- Two orders at the mark that a task is in a list of times. By reading: as long as nobody else wakes the task, the wakeup orders the same. Otherwise the search ends at a report before the order counts.
- The fence in a form that is there only to go wrong.

Only the cases with evening out get to some places in the library. All orders there are the weakest already.

## What has to go wrong

16 cases, and all do: 15 with both memories, one with x86 only. In the first nine the library says nothing. The other seven end at a report of the library.

| Case | What comes out |
|---|---|
| a task looks, finds nothing, and then notes that it waits | both CPUs halt. The task is in the list, and nobody looks there any more |
| nobody waits until a stack is left: a task gives up | two CPUs on one stack |
| the same, a task is woken | two CPUs on one stack |
| the same, a number is used again | two CPUs on one stack |
| the next CPU waits until the stack is left, but the old task goes in and the next one comes out in two steps | two CPUs wait for each other |
| a CPU notes only after its last look that it has halted, one queue | a task is ready, and the CPU that could run it has halted |
| the same with taking | the same |
| fixed, and a CPU to spare | a task is ready behind one that keeps its CPU, the other CPU has halted. This is what that way is |
| two CPUs take from each other, and each holds the lock of its own queue | each waits for the lock of the other. With x86 only, it belongs to evening out |
| a task sleeps until a time, somebody else wakes it, it sleeps until a time again | "is still in a list of times" |
| the same, and it ends | the same |
| a lock that is left free is given back by a task that does not have it | the library reports it |
| the same with a lock that is handed over | the library reports it |
| a task ends while it is in a list of those who wait | the library reports it |
| a task is woken for a lock and ends without asking again | the library reports it |
| a task takes a lock while it waits in another list | the library reports it |

Single mistakes put into the library: [mistakes.md](mistakes.md).

## Cases that stay open

21 cases did not come to their end, with x86, 2 CPUs and 2 GiB without swap. The states are the last full 500,000 that were reached.

| Way | Case | States so far | Ended by |
|---|---|---|---|
| taking, all seven | from the start | 14.5 million each | memory, after 51 to 133 s |
| taking, and taking half | one wakes the next | 14.5 million each | memory, after 107 s |
| taking, all note in one word that they have halted | the same | 29.0 million | memory, after 187 s |
| taking, woken where it is woken | the same | 26.0 million | memory, after 125 s |
| evening out | no CPU to spare | 6.5 million | more than 40 words |
| evening out | each keeps its CPU | 0.5 million | more than 40 words |
| evening out | one wakes the next, from the start | 14.5 million each | memory |
| evening out, woken on one that has halted | no CPU to spare, each keeps its CPU, one wakes the next, from the start | 14.5 million each | memory |
| evening out and taking | one wakes the next | 29.0 million | memory, after 372 s |
| evening out and taking | from the start | 14.5 million | memory |

All have 3 CPUs. 3 of the 21 run by chance: taking in both cases, and the one with one word.

14.5 million says nothing about the size of a case. Calculated: the table of states doubles after 14.68 million, and the old and the new one together take 1.6 GiB. The next time is after 29.36 million.

## With x86 only

139 cases, 95 usual and 44 large.

| | Usual | Large | Why |
|---|---|---|---|
| taking | 66 | 27 | too many orders. By the rules of the language the search keeps every fence, and a CPU that halts or puts a task into a queue has one. An example that ran with both: 0.75 million states with x86, 12.2 million by the rules |
| evening out | 28 | 16 | no end. A CPU that has halted looks at the queues of the others whenever its timer comes. By reading: the rules let it find the old lengths any number of times. The search holds 9 fences of a CPU and 100 writes of a word, and stops when there are more. Every halt adds a fence, or with evening out alone two writes to a lock |
| two hold both locks, see above | 1 | | the same |
| a lock that is handed over after one wakeup in vain, two are woken in vain | | 1 | too many orders: 12.0 million states with x86 alone |

For taking this was not tried case by case. Six of the seven ways have at least two usual cases with both memories. The one that takes half of the tasks, the newest ones, has three large ones.

By chance a search can come to an end although orders without one exist. So evening out, alone and with taking, runs by the rules in one case each. Evening out with tasks that are woken on a CPU that has halted has **no case by the rules of the language**. By chance it came to the limit of fences: "no end, or too long". The end of one such run:

1. CPU 1 writes that the second of two tasks has ended.
2. CPU 0 halts, its timer comes, and it reads the old number: one task has ended. It looks at the queues and halts again.
3. Four times it reads that old number. Then it comes to its tenth fence, and the search stops.

The number of ended tasks belongs to the cases and not to the library. In a copy in which it is always read new, 17 cases ran by chance, 5,000 orders each:

| | Right | At the limit of fences | More than 40 words |
|---|---|---|---|
| evening out | 14 | | 3 |
| evening out and taking | 17 | | |
| evening out, woken on one that has halted | 11 | 5 | 1 |

In the 5 the CPU that came to the limit had read an old length of a queue five to eight times. Whether they end with a higher limit was not tried, and why evening out with taking does not come to it was not looked into. So no mistake was found there, and nothing is shown either.

## Time and memory

With 2 CPUs and 2 GiB without swap. The kernel was started in virtual machines on the same computer meanwhile, so the times are rather too long.

| | Time | Memory at most |
|---|---|---|
| usual part, two searches at a time | 81 s | 0.7 GiB |
| `make check-library`, with building and the comparison | 167 to 239 s | |
| 79 of the 83 large cases, one at a time | 32 min, the longest 136 s | 1.2 GiB |
| one of them, below | 123 s | 2.0 GiB |
| 1,000,000 programs by chance, which try the explorer itself | 172 s | 11 MiB |

All with taking, 3 CPUs, x86 only, one wakes the next:

| Case | States | 2 GiB without swap |
|---|---|---|
| woken where it is woken, the smaller one in which one still looks | 19,275,195 | fits alone, 1 MiB is left |
| the newest one | 19,045,651 | does not fit |
| half of them, the newest ones | 19,045,527 | does not fit |
| all note in one word, the smaller one in which one still looks | 26,943,348 | does not fit |

The three came to their end, and right, with up to 2 GiB of swap. How much of that they used was not measured.

## What it does not say

- Larger cases. 3 CPUs with 3 tasks, and 2 CPUs with 4, are the most in which all orders were tried. Two of the [mistakes](mistakes.md), 111 and 121, were noticed by none of the cases that ran when they were last tried with them, at commit 399256e. Each has a test of its own.
- That every task gets its turn. It is checked that an end can be reached from every state.
- A wakeup that is left over, and one message for a CPU that goes on by itself, are allowed. The cases do not count them.
- What smp-locks says about reads that get their value from a later write holds here as well.
