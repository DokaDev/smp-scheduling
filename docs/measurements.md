<!-- SPDX-License-Identifier: GPL-2.0-or-later -->
# Measurements

`tools/measure.py` at commit 1894079 on 2027-01-02: 60 boots, 10 of each of six kinds with other rows, in two series of five about four hours apart. The tables were made by `tools/join.py` at commit 0588378. One AMD CPU, with KVM. The kernel runs in a virtual machine with 8 CPUs, and that one runs in another virtual machine. The "real" CPUs below are those of the outer one: 8, and 4 in a part of "Fewer real CPUs". How it was measured, and what the numbers do not say, is at the [end](#how-it-was-measured).

To read the tables:

- A cell is the median of the boots, in brackets the smallest and the largest boot if they differ. The number of a boot is the median of its rounds.
- Numbers without a unit are ns. "k" is a thousand, "M" a million.
- **Work** is a number of multiplications that touch no memory. "10 µs of work" is as many as take 10 µs while all CPUs are busy.
- A **turn** is the time from when a task gets a CPU until another one gets it. It ends when the task gives up or sleeps, and by the timer only where that is said: then after 1 ms. A **message** is an interrupt from one CPU to another one. A CPU that has **halted** does nothing until an interrupt comes.
- "The same under a second name" is the way in the row above once more, with queues and code of its own. What is different between these two rows is not a difference of the ways.
- A difference between two ways is called one only if it has the same sign in all 10 boots and is larger than the largest one between two names of the same way in any boot, in the same group of rows. In the group in which the two names were closest they differed by a factor of at most 1.005 in a boot, in the one in which they were furthest apart by 2.63, and in half of the 87 groups by 1.08 or less. "No difference was seen" means that this was not so. Where a group has no second name only its numbers are shown.
- `*` is in the tables about locks only: at least half of the blocks of this cell ended after a fixed number of messages and not after their time.

## Whether the numbers can be right

Of some things it is known before what has to come out. They are measured in each boot with the others. The third column is what came out:

| What | Has to be | Was |
|---|---|---|
| two looks at the clock, one directly after the other | 20, as in the notes on one CPU | 20 |
| 100 multiplications between two looks | 100 times one of them, and the two looks: 86.2 to 87.5 | 80.1 to 80.2, in single boots up to 90.2 |
| the same way under two names, largest difference in a boot | nothing | a factor of 1.005 to 2.63, by group of rows |
| one task alone on a CPU, largest difference between two ways | nothing | 1.2 % between two medians |
| tasks of different length, all ways but "fixed": work and halting of all CPUs together | the whole time, without what was missing while all only computed: 5 %, over all boots together | 94.7 (81.7 to 97.4) %, smallest and largest of 600 blocks |
| the times of all tasks that share the CPUs, together, after 1 s | the time of the CPUs, to 5 % | so in every run |
| one queue for 3 tasks on 2 CPUs, the time of each after 1 s | equal, to 5 % | at most 4.7 ms from an equal part, which is 667 ms |
| the same with queues from which no task is ever moved | 75, 75 and 150 % of an equal share | 75 (74.9 to 75) % and 150 % |
| an interrupt at each CPU after the last message to it | after every block | after every block |
| messages received in the whole boot | not more than were sent | so in every boot |

The third, fourth and fifth row are only shown. The others are checked by the kernel itself. Three of them have to hold however fast the CPUs are: the times of all tasks together, the interrupt after the last message, and the messages received. If one of these is wrong the series stops. The other four are judged by a time, and a CPU that was taken away can be the reason: the round is made again, and if that does not help the boot is left out and made again. In "Fewer real CPUs" it is only printed. None of them was wrong in 23,020 rows. In the fifth row a CPU that is slower than the fastest one counts as time that is missing, as in the rows further down. The clock moves in steps of 10, so the first two can only be right to one step.

What leaves the virtual machine was measured alone, as it is in many of the rows below. On another computer it takes another time:

| What | Time |
|---|---|
| an instruction that always leaves it | 6.29 k (6.23 k to 6.33 k) |
| the timer is set | 6.97 k (6.9 k to 7.02 k) |
| an interrupt is ended | 6.72 k (6.68 k to 8.37 k) |
| a message is sent | 6.88 k (6.8 k to 8.46 k) |

All four took between 6.29 and 6.97 µs.

## A task gives up

Two tasks for each CPU do nothing but give up, for 10 ms. The cell is the time from one task to the next one on a CPU: the time of the block, times the number of CPUs, divided by all turns. With one queue all ready tasks are in the same one behind one lock. A task that gives up goes back into it, but another CPU must not run it while the old one is still on its stack. Four ways to prevent that were compared, and a queue for each CPU, where the question does not come up. There a CPU takes a task from another queue only if its own is empty, which did not happen here:

| Way | 1 CPU | 2 | 4 | 8 |
|---|---|---|---|---|
| one queue, the task is put back when its CPU has left the stack | 34.9 (33.8 to 44.6) | 154 (149 to 165) | 1.17 k (1.04 k to 1.21 k) | 4.14 k (4.03 k to 4.28 k) |
| the same under a second name | 35 (33.9 to 40) | 155 (151 to 164) | 1.09 k (950 to 1.22 k) | 4.11 k (3.96 k to 4.28 k) |
| one queue, put back at once, other CPUs pass it over until then | 42.2 (40.1 to 45.9) | 133 (126 to 149) | 625 (561 to 663) | 2.48 k (2.42 k to 2.58 k) |
| one queue, put back at once, a CPU that takes it waits until then | 36.3 (35.2 to 44.7) | 126 (112 to 130) | 560 (528 to 592) | 2.13 k (1.99 k to 2.22 k) |
| one queue, its lock is held until then | 37.9 (36.8 to 43.1) | 169 (109 to 204) | 848 (766 to 956) | 3.37 k (3.16 k to 3.52 k) |
| a queue for each CPU | 41.2 (40.2 to 46.6) | 43.3 (40.5 to 50) | 50.1 (47.1 to 52.6) | 56.6 (51.6 to 64.7) |

With one CPU no difference between any two ways was seen. With 8 CPUs giving up took 36 to 72.6 times as long with one queue as with a queue for each CPU. The four ways with one queue were then all different. The quickest was to put the task back at once and to let a CPU that takes it wait, next came passing it over, then holding the lock, and the slowest was to put it back only when its CPU has left the stack: 1.97 times the quickest. With 4 CPUs it was the same order, but between the two quickest no difference was seen.

With 8 CPUs, the same once more in other words. "Single" is a run of its own: from before giving up in one task until after it in the next one on the same CPU, with the median and the number that 99 of 100 stay below. The third column is how many turns began on another CPU than the turn before of the same task. The last two are the parts of the CPUs: 100 % is an equal part of all turns:

| Way | single, median | 99 of 100 | turns on another CPU | least part of a CPU | largest part |
|---|---|---|---|---|---|
| one queue, the task is put back when its CPU has left the stack | 3.09 k (1.96 k to 4.17 k) | 16.1 k (11.6 k to 21.7 k) | 83.8 (83.5 to 84.5) % | 72 (63.7 to 78.8) % | 161 (151 to 176) % |
| the same under a second name | 3.4 k (2.42 k to 4.23 k) | 14.5 k (10.9 k to 17.1 k) | 84.1 (83.6 to 84.5) % | 72.6 (65.8 to 79.9) % | 139 (130 to 145) % |
| one queue, put back at once, other CPUs pass it over until then | 1.52 k (1.24 k to 1.87 k) | 10 k (7.18 k to 16.1 k) | 86.3 (85.4 to 86.5) % | 69.2 (64.5 to 81.8) % | 143 (127 to 146) % |
| one queue, put back at once, a CPU that takes it waits until then | 1.57 k (1.1 k to 1.87 k) | 10.8 k (8.31 k to 18.9 k) | 85.9 (84.5 to 86.3) % | 64.8 (55.4 to 71.8) % | 150 (139 to 157) % |
| one queue, its lock is held until then | 2.52 k (1.37 k to 3.78 k) | 21.2 k (13 k to 29.6 k) | 84 (83.2 to 85.1) % | 50.8 (45.5 to 60.8) % | 198 (167 to 229) % |
| a queue for each CPU | 80.2 (80.1 to 80.2) | 100 (90.2 to 100) | 0 % | 76.5 (71.6 to 83.2) % | 127 (121 to 133) % |

With one queue 83.8 to 86.3 % of the turns were on another CPU than before, with a queue for each CPU none. By a single median a queue for each CPU was quicker than all others, and the two ways that put the task back at once were quicker than putting it back late. Nothing more is read from this column: with one queue a single switch is anything from short to very long, the same way differed by a factor of up to 1.68 under its two names, and 3 of the 6 medians were more than 5 % apart in the two series, by a factor of up to 1.23. No difference in the parts of the CPUs is named either: the same way had 161 % as its largest part under one name and 139 % under the other.

## When the one queue becomes the limit

Two tasks for each CPU work for some time and give up, again and again. A cell is how much of the time of all CPUs was work, if each CPU were as fast as the fastest. What is missing to 100 % is the lock of the queue and the switches, and also the time in which a CPU was taken away or was slower. "One queue" is all ready tasks behind one lock. "Own queues" is a queue for each CPU, and a CPU whose queue is empty takes one task from the longest other one. First with work that is always the same:

| Work | one queue, 2 CPUs | 4 | 8 | own queues, 2 CPUs | 4 | 8 |
|---|---|---|---|---|---|---|
| 0.5 µs | 85.5 (83.8 to 87.8) % | 81.8 (80.2 to 83.3) % | 13.7 (12.6 to 14.1) % | 89.6 (87.4 to 91.2) % | 88 (85.8 to 89.6) % | 86.7 (84.3 to 87.9) % |
| 1 µs | 90.2 (88.8 to 91) % | 88.9 (87.7 to 90.4) % | 80.3 (73.8 to 82.9) % | 92.5 (90.7 to 94.3) % | 92.2 (91.3 to 92.8) % | 91.2 (88.4 to 93.2) % |
| 2 µs | 93.4 (92.1 to 94.4) % | 93.3 (91.1 to 94.4) % | 91.6 (86.4 to 92.5) % | 94.8 (93.7 to 96.1) % | 94.1 (93 to 96) % | 92.9 (90.5 to 93.9) % |
| 5 µs | 95.8 (94.6 to 96.2) % | 95.4 (92.8 to 96.4) % | 93.8 (88.9 to 95.5) % | 95.8 (95.2 to 96.7) % | 96.1 (95 to 97) % | 94.7 (92.3 to 95.6) % |
| 20 µs | 96.5 (95.4 to 97.5) % | 96.1 (95.1 to 97) % | 95.3 (92.7 to 97.3) % | 96.9 (94.5 to 97.7) % | 96.8 (95 to 97.6) % | 95.6 (94.8 to 96.6) % |
| 100 µs | 96.6 (96 to 97.6) % | 97 (94.1 to 97.9) % | 96.2 (93.6 to 97.6) % | 96.7 (96.2 to 97.8) % | 97.1 (96.3 to 97.6) % | 96.1 (93.9 to 97.2) % |
| 1 ms | 97.2 (96.2 to 97.8) % | 96.8 (96.5 to 98.4) % | 96.2 (93.9 to 97.7) % | 97.4 (96 to 97.8) % | 97.4 (96.5 to 98.2) % | 96.5 (95.6 to 97.8) % |

With own queues it was 86.7 % or more in every cell. With one queue and 8 CPUs it fell to 13.7 % with the shortest work. From 1 µs on no difference between the two was seen with 8 CPUs. At 1 µs that is close: one queue had less in all 10 boots, but under its second name it had 70.4 % and not 80.3. With 2 and 4 CPUs there was no second name, so these are only shown.

Then with work whose length is drawn by chance, with the same mean:

| Work | one queue, 2 CPUs | 4 | 8 | own queues, 2 CPUs | 4 | 8 |
|---|---|---|---|---|---|---|
| 0.5 µs | 84.1 (81.8 to 85.8) % | 71 (69 to 74.4) % | 13.9 (12.6 to 15.1) % | 88.9 (87 to 90.2) % | 87.2 (85.3 to 88.7) % | 87 (85.7 to 87.9) % |
| 1 µs | 90.4 (88.7 to 92.1) % | 86.4 (84.9 to 87.7) % | 44.9 (41.5 to 47.9) % | 92.2 (89.5 to 93.4) % | 92.3 (92 to 94) % | 91.2 (89.3 to 91.5) % |
| 2 µs | 93.6 (92.3 to 94.8) % | 92.2 (91.6 to 93) % | 88.5 (87.7 to 89.1) % | 95 (94 to 95.5) % | 94.1 (93.2 to 95) % | 93.2 (92.2 to 94.6) % |
| 5 µs | 96.1 (94.6 to 97) % | 94.8 (94.2 to 95.8) % | 93.3 (90.8 to 94.4) % | 96.2 (94 to 97.1) % | 95.8 (94.6 to 97) % | 94.5 (90.9 to 95.6) % |
| 20 µs | 96.8 (96.2 to 97.2) % | 96.4 (95.2 to 97.5) % | 95.9 (94.4 to 97) % | 96.5 (95.9 to 97.5) % | 96.8 (96.5 to 97.7) % | 95.7 (94.4 to 97.1) % |
| 100 µs | 97 (95.7 to 97.3) % | 96.4 (95.1 to 97.4) % | 96.1 (92.2 to 97.1) % | 97 (95.2 to 98.4) % | 97.3 (94.2 to 98.1) % | 96.5 (92 to 97) % |
| 1 ms | 97.7 (96.5 to 98.4) % | 97 (95.1 to 98.1) % | 96.6 (91.8 to 98.1) % | 97.4 (96.6 to 98.5) % | 97.2 (96.5 to 98.2) % | 95.6 (91.1 to 96.6) % |

Here one queue with 8 CPUs had less than own queues up to 2 µs, and from 5 µs on no difference was seen. With 1 µs it was 44.9 (41.5 to 47.9) %, where work that is always the same had 80.3 (73.8 to 82.9) %. With own queues it was 87 % or more in every cell again.

Where one queue becomes the limit can be calculated too. If the work is always the same the CPUs line up, and nobody has to wait for the lock as long as the work is longer than the accesses of all other CPUs together. For work by chance there is a rule in the [papers](papers.md#one-queue-or-one-for-each-cpu): an access must not be longer than 1/(2P − 1) of the work, with P CPUs. The time to give up with one CPU and no work, from the section before, is used as the length of an access: 34.9 (33.8 to 44.6). "Found" is the longest work of the two tables above at which one queue had less than 90 % of what own queues had:

| CPUs | always the same, calculated | found | by chance, calculated | found |
|---|---|---|---|---|
| 2 | 34.9 | below 500 | 105 | below 500 |
| 4 | 105 | below 500 | 244 | 500 |
| 8 | 244 | 1 k | 523 | 1 k |

Where a limit was found the work was 1.91 to 4.1 times as long as calculated. "Found" is only as exact as the steps between the lengths of work that were tried. With 8 CPUs and work that is always the same it is not firm: with 1 µs one queue had 0.877 (0.804 to 0.955) times what own queues had, and the first series alone gives 1 µs, the second one 500 ns. The length of an access is not exact either. Who gives up takes the lock twice, and the switch to the other stack is between the two and not behind the lock, but it is in the 34.9. So with one CPU less than that is behind the lock. With more of them the line of the lock has to come over from another CPU, which takes longer. Neither was measured alone. So the 1.91 to 4.1 times hold for this calculation, and do not say how long an access is.

The work touches no memory, so it costs nothing here that a task goes from CPU to CPU. This is the limit by the lock alone. With one queue and 8 CPUs 84.2 to 87.3 % of the turns began on another CPU than the one before of the same task if the length is drawn by chance. If all are equally long it was 84.4 % with 0.5 µs and 8.54 to 19.4 % from 1 µs on. With own queues it was none.

## A task wakes another one

One task wakes another one that sleeps, and the other one wakes it in the same way. Measured is the time from the call until the woken one runs, and until the one that wakes can go on. What matters is what the CPU does on which the woken one has to run: it is the same CPU, it looks for a task in a loop, or it has halted. The last two columns count what was sent and how often that CPU had halted, for each wakeup. First with a queue for each CPU, where a woken task goes back to the CPU on which it ran last:

| The CPU of the woken task | until it runs | 90 of 100 | until the waker goes on | messages | halts |
|---|---|---|---|---|---|
| is the one of the waker, which falls asleep | 95.2 (85.2 to 105) | 110 (105 to 120) | 30.1 | 0 | 0 |
| looks for a task in a loop | 153 (145 to 170) | 190 (160 to 210) | 80.2 (80.1 to 90.2) | 0 | 0 |
| has halted for 50 µs | 15.2 k (14.4 k to 17 k) | 20.4 k (18.2 k to 25.7 k) | 5.87 k (5.83 k to 6.14 k) | 1 | 1 |
| has halted for 5 ms | 63.1 k (54.4 k to 76 k) | 84.8 k (72.6 k to 93.8 k) | 12 k (11 k to 14 k) | 1 | 1 |

Waking a task on a CPU that has halted took 102 (89.1 to 121) times as long after 50 µs as on a CPU that looks in a loop, and 410 (330 to 523) times after 5 ms. A message was sent only where the CPU had halted.

The same with one queue for all CPUs:

| The CPU of the woken task | until it runs | 90 of 100 | until the waker goes on | messages | halts |
|---|---|---|---|---|---|
| is the one of the waker, which falls asleep | 80.2 (80.1 to 90.2) | 100 (80.2 to 110) | 30.1 | 0 | 0 |
| looks for a task in a loop | 123 (110 to 135) | 175 (155 to 195) | 50.1 | 0 | 0 |
| has halted for 50 µs | 15.6 k (14.3 k to 18.2 k) | 21.3 k (18.4 k to 22.8 k) | 5.96 k (5.81 k to 7.12 k) | 1 | 1 |
| has halted for 5 ms | 66 k (57 k to 75 k) | 89.9 k (83.2 k to 96.4 k) | 12.6 k (11.4 k to 13.9 k) | 1 | 1 |

The order of the four was the same. Where the CPU looks in a loop one queue was quicker, 123 (110 to 135) against 153 (145 to 170): in all 10 boots, in 0.783 (0.694 to 0.957) times the time that it took with own queues. That is hardly more than what two names of the same way can differ here, a factor of up to 1.25 in a boot. On the same CPU and on one that has halted no difference between the two was seen.

The call came when the CPU had halted for 50 µs or for 5 ms, by the clock of the one that wakes. From its beginning to its end a halt took at least 63.8 µs and 5.04 ms, and 103 µs and 5.11 ms at most, by the median of the rounds. The wakeup itself is in that. KVM looks in a loop itself before it lets a halted CPU go, and for how long depends on the halts before ([notes](wakeups.md#in-a-virtual-machine)). So the two lengths were not mixed in one block.

On a CPU that is busy the woken task has to wait until the turn of the running one is over, here 1 ms. That is a choice and not a cost. Measured is what comes on top of it, from the end of the turn until the woken one runs:

| Where the ready tasks are | until it runs | 90 of 100 |
|---|---|---|
| a queue for each CPU | 22 k (20.3 k to 25.9 k) | 33 k (27.7 k to 39.1 k) |
| one queue | 21.4 k (19.7 k to 26.9 k) | 32.5 k (25.1 k to 36 k) |

The woken task ran 21.4 and 22 µs after the end of the turn. In that are the interrupt of the timer and one switch.

## A message to another CPU

Two CPUs send each other messages in turns, without any task being woken. Measured is what the sender pays, and when the handler of the other CPU begins. The last column has one clock only: until the sender reads a word that the handler has written. The other CPU computes, has halted, or computes with interrupts off until the message was sent:

| The other CPU | sender pays | arrives after | 90 of 100 | sender reads the answer after |
|---|---|---|---|---|
| computes | 6.87 k (6.8 k to 8.18 k) | 12.7 k (12.6 k to 15.3 k) | 17.1 k (15.4 k to 18.9 k) | 12.8 k (12.7 k to 15.4 k) |
| the same under a second name | 6.9 k (6.8 k to 8.47 k) | 13.4 k (12.6 k to 15.2 k) | 16.3 k (15.1 k to 18.3 k) | 13.5 k (12.6 k to 15.3 k) |
| has halted for 50 µs | 5.8 k (5.73 k to 7.08 k) | 7.39 k (7.21 k to 8.58 k) | 10.6 k (9.88 k to 11.3 k) | 7.48 k (7.29 k to 8.64 k) |
| has halted for 5 ms | 12.4 k (11.4 k to 14.4 k) | 50.7 k (47.6 k to 62.8 k) | 70.6 k (64.8 k to 80.1 k) | 50.9 k (47.8 k to 63 k) |
| has interrupts off | 6.87 k (6.82 k to 8.49 k) | 6.76 k (6.7 k to 7.94 k) | 8.74 k (8.06 k to 9.4 k) | 20 k (19.3 k to 23.2 k) |

A message arrived later at a CPU that computes than at one that had halted for 50 µs, 1.72 (1.68 to 1.83) times as late. After 5 ms of halting it took 6.58 (5.62 to 7.21) times as long as after 50 µs. The reason was not looked at.

With interrupts off it counts from the moment that they are on again, by one clock, and the answer contains the time for which they were off. So the last row is not compared with the others.

## Work that comes unevenly

The first CPU starts 32 tasks while the 7 others have halted: 16 of 2 ms, 8 of 5, 4 of 12 and 4 of 25. Turns end after 1 ms. Measured is the time until all are done, divided by the best possible: all work, divided by 8 times what the fastest of the 8 CPUs did right before the round. So 1 would be perfect, and 8 is one CPU that does everything. The ways:

- **one queue**: all ready tasks are in one, and each CPU takes the next one.
- **fixed**: a queue for each CPU, and a task stays where it was started.
- **taking one**, **taking half**: a queue for each CPU, and a CPU whose queue is empty takes one task, or half of them, from the longest other one.
- **evening out**: a queue for each CPU. After every 4 turns a CPU compares its own with the longest one, and takes half of the difference.
- **both**: taking one and evening out together.

The tasks are started in two orders, the short ones first and the long ones first:

| Way | short ones first | long ones first | halted before the end | moves | messages |
|---|---|---|---|---|---|
| one queue | 1.34 (1.32 to 1.36) | 1.35 (1.32 to 1.39) | 20 (19.6 to 21.3) % | 55.5 (51 to 67) | 7 |
| the same under a second name | 1.35 (1.33 to 1.39) | 1.34 (1.32 to 1.39) | 20.3 (19.8 to 21.3) % | 55.5 (46 to 72) | 7 |
| fixed | 8.47 (8.42 to 8.52) | 8.44 (8.41 to 8.55) | 87.5 (87.5 to 87.6) % | 0 | 0 |
| taking one | 1.46 (1.44 to 1.47) | 1.55 (1.53 to 1.56) | 26.9 (26.1 to 27) % | 10 | 7 |
| taking half | 1.36 (1.26 to 1.46) | 1.38 (1.29 to 1.46) | 20.5 (16.2 to 23.9) % | 19 (15 to 23) | 7 |
| evening out | 1.57 (1.56 to 1.68) | 1.53 (1.49 to 1.56) | 31.1 (29 to 33.6) % | 19 (16 to 25) | 0 |
| both | 1.38 (1.37 to 1.42) | 1.48 (1.41 to 1.53) | 22.3 (21.1 to 23.3) % | 24 (20 to 26) | 7 |

All ways that move tasks were between 1.34 and 1.57 times the best possible. One queue and taking half were the lowest in both orders, and no difference between these two was seen. Taking one and evening out took longer than one queue in both. "Both" was as low as the lowest with the short ones first, and not with the long ones first. "Fixed" leaves all tasks on the first CPU, so about 8 is what has to come out. The last three columns are from the blocks with the short ones first: for how much of the time of all CPUs they had halted, how often a task went on on another CPU, and how many messages were sent.

## Shares

One task more than there are CPUs, and none gives up: its turn ends after 1 ms. Measured is the time that each task had. 100 % is an equal part, "least" is the task that had the smallest one, "largest" the one with the most. Read after 0.1 and 1 s of the same run. The ways:

- **one queue**: all ready tasks are in one, and each CPU takes the next one.
- **fixed**: a queue for each CPU, and a task stays where it was started.
- **taking**: a queue for each CPU, and a CPU whose queue is empty takes one task from the longest other one.
- **evening out**: a queue for each CPU. After some turns a CPU compares its own with the longest one and takes half of the difference, at least one task. After 4 turns, after 5, or after 2 to 6, drawn anew each time.

3 tasks on 2 CPUs:

| Way | least, 0.1 s | largest | least, 1 s | largest | moves in 1 s |
|---|---|---|---|---|---|
| one queue | 98.5 (96.9 to 99.5) % | 101 (101 to 104) % | 99.7 (99.6 to 99.9) % | 100 % | 1.91 k (1.8 k to 1.95 k) |
| the same under a second name | 98.6 (97.1 to 99.5) % | 101 (100 to 103) % | 99.8 (99.5 to 99.9) % | 100 (100 to 101) % | 1.92 k (1.86 k to 1.94 k) |
| fixed | 74.7 (74.4 to 74.8) % | 150 % | 75 (74.9 to 75) % | 150 % | 0 |
| taking | 74.6 (74.4 to 74.7) % | 150 % | 75 (74.1 to 75) % | 150 % | 0 |
| evening out, every 4 turns | 78.7 (74.4 to 88.8) % | 112 (110 to 113) % | 86.4 (76 to 93) % | 111 (107 to 113) % | 472 (454 to 483) |
| evening out, every 5 | 96.8 (94.8 to 98.6) % | 104 (102 to 108) % | 98.9 (96.6 to 99.6) % | 102 (100 to 105) % | 378 (365 to 387) |
| evening out, after 2 to 6 | 94.6 (88.4 to 97.5) % | 105 (102 to 109) % | 99.1 (98.2 to 99.4) % | 101 (101 to 102) % | 385 (368 to 395) |

After 1 s the task with the least had 99.7 % of an equal part with one queue, and 86.4, 98.9 and 99.1 % with evening out every 4 turns, every 5, and after 2 to 6. All three were further from equal than one queue, by the largest part divided by the least one. Every 4 turns was further than the two others, and between these no difference was seen. With "fixed" and with "taking" two tasks share one CPU to the end and nothing was moved: no CPU runs out of work, so none takes anything.

9 tasks on 8 CPUs:

| Way | least, 0.1 s | largest | least, 1 s | largest | moves in 1 s |
|---|---|---|---|---|---|
| one queue | 98.4 (95.9 to 98.8) % | 102 (101 to 108) % | 99.6 (99.3 to 99.8) % | 100 (100 to 101) % | 6.98 k (6.43 k to 7.22 k) |
| the same under a second name | 98 (94 to 98.9) % | 102 (101 to 104) % | 99.6 (99.4 to 99.7) % | 100 (100 to 101) % | 7.05 k (6.67 k to 7.23 k) |
| fixed | 55.8 (55.4 to 56) % | 112 % | 56.1 (55.6 to 56.2) % | 112 % | 0 |
| taking | 55.9 (55.4 to 56) % | 112 % | 56.1 (55.7 to 56.2) % | 112 % | 0 |
| evening out, every 4 turns | 78.5 (56.7 to 92.6) % | 106 (104 to 108) % | 94.4 (88.5 to 97.7) % | 102 (102 to 103) % | 1.84 k (1.78 k to 1.86 k) |
| evening out, every 5 | 95.6 (90.1 to 98.3) % | 104 (102 to 109) % | 97.1 (89.5 to 98.7) % | 102 (101 to 103) % | 1.49 k (1.45 k to 1.52 k) |
| evening out, after 2 to 6 | 96.5 (93.8 to 98.4) % | 103 (102 to 105) % | 99 (98.3 to 99.5) % | 101 % | 1.87 k (1.82 k to 1.9 k) |

Here the task with the least had 99.6 % after 1 s with one queue, and 94.4, 97.1 and 99 % with evening out every 4 turns, every 5, and after 2 to 6. Again all three were further from equal than one queue. After 2 to 6 turns was nearer than every 4, and every 5 was not told apart from either. With "fixed" and "taking" the largest part has to be 112.5 %, as 7 tasks have a CPU alone. Evening out moved a task 1.49 k to 1.87 k times in 1 s, one queue 6.98 k times.

With 9 tasks on 8 CPUs the timer that ends a turn came 22.6 to 28.8 µs late on average, by way. The latest one in a run of 1 s came between 670 µs and 47.1 ms late. That is one single timer in a run and says nothing about the ways. In 2.91 (1.97 to 8.34) % of the switches with one queue, and 6.76 (5.61 to 11.5) % with evening out every 4 turns, a turn on another CPU had begun less than 10 µs away. If all 8 always switched together it would be 88 %.

## A task moves to another CPU

A task passes over its memory, one word in each 64 bytes, in an order that the CPU cannot guess. Then it is measured how long the next pass takes. Between the two it goes on at once, or it sleeps and is woken, on the same CPU or on another one. What is in the columns:

- **has not slept**: two passes, one after the other, on one CPU.
- **slept, same CPU**: in between it slept and was woken on the same CPU.
- **moved, written before**: in between it was woken on another CPU. On the old one it had written the memory, so only the caches there had what is right.
- **moved, only read**: the same, but on the old CPU it had only read. The memory was taken out of all caches before, otherwise the new CPU would still have had it.
- **the same, only read**: as the one before, but it was woken on the same CPU. What the move itself costs is the difference between these two, and not the one to "slept, same CPU". With 1 and 4 MiB only.
- **second pass after the move**: one more pass on the new CPU, right behind that of "moved, written before".

First pass afterwards, from the first CPU to the second one:

| Memory | has not slept | slept, same CPU | the same, only read | moved, only read | moved, written before | second pass after the move |
|---|---|---|---|---|---|---|
| 4 KiB | 90.2 | 90.2 (90.2 to 110) | not tried | 1.56 k (1.22 k to 1.59 k) | 1.57 k (1.27 k to 1.58 k) | 100 (90.2 to 100) |
| 32 KiB | 631 (621 to 792) | 741 (701 to 882) | not tried | 6.58 k (6.33 k to 6.86 k) | 6.89 k (6.24 k to 7.36 k) | 696 (691 to 1.26 k) |
| 256 KiB | 12.1 k (11.8 k to 14.9 k) | 12.8 k (12 k to 17.8 k) | not tried | 50.5 k (47.4 k to 64.5 k) | 51.4 k (49.9 k to 52 k) | 14.6 k (12.4 k to 15.8 k) |
| 1 MiB | 161 k (157 k to 167 k) | 161 k (160 k to 173 k) | 238 k (215 k to 330 k) | 263 k (218 k to 485 k) | 216 k (206 k to 222 k) | 173 k (165 k to 180 k) |
| 4 MiB | 875 k (826 k to 2.56 M) | 845 k (824 k to 979 k) | 5.02 M (2.06 M to 5.9 M) | 3.25 M (1.38 M to 6.23 M) | 921 k (861 k to 1.07 M) | 935 k (831 k to 1.05 M) |

Up to 256 KiB the first pass after a move took 3.87 to 17.3 times as long as after a sleep on the same CPU, the most with the least memory. With 1 MiB that had been written it took 1.35 (1.2 to 1.39) times as long, and with 4 MiB no difference was seen. The second pass after a move was within the boots of a second pass after a sleep on the same CPU, with one exception: with 4 MiB that were only read it took 1.91 ms, and after the sleep 1.04 ms at most. With 1 and 4 MiB no difference was seen between "moved, only read" and "the same, only read" either. So what that pass takes there cannot be called a cost of the move. Between "slept, same CPU" and "has not slept" none was seen with any size.

The same with the memory written before, between other CPUs of the machine:

| Memory | CPU 0 to 1 | 0 to 5 | 3 to 6 |
|---|---|---|---|
| 4 KiB | 1.57 k (1.27 k to 1.58 k) | 1.58 k (1.53 k to 1.59 k) | 1.58 k (1.48 k to 1.64 k) |
| 32 KiB | 6.89 k (6.24 k to 7.36 k) | 7.06 k (6.54 k to 7.58 k) | 6.77 k (6.63 k to 7 k) |
| 256 KiB | 51.4 k (49.9 k to 52 k) | 51.9 k (50.6 k to 53.8 k) | 52.5 k (50.3 k to 56.9 k) |
| 1 MiB | 216 k (206 k to 222 k) | 220 k (208 k to 224 k) | 222 k (204 k to 227 k) |
| 4 MiB | 921 k (861 k to 1.07 M) | 894 k (867 k to 1 M) | 886 k (873 k to 1.02 M) |

These three have no second name. Their boots overlap with every size.

- Some first passes took more than twice as long as that of a task that had not slept. "Times" is here by the median of all rounds of the same boot in which it had not slept, under both names. With 4 MiB that was the rule where the memory had been taken out of the caches and read: 79 of 100 blocks, 60 of them with a second pass that was as slow. It was so in 31 of 300 of all others too, 30 of them in both passes, also where the task had stayed. At most it was 8.54 times. With 1 MiB it was 26 of 100 and 2 of 300. Why is not shown.
- So the cells of 4 MiB that were only read are not exact: "moved, only read" was 4.52 ms in the first series and 2.67 ms in the second one.
- With 256 KiB the first pass after a move took less than twice that of a task that stayed in 16 of 200 blocks. Why was not looked at.
- What was written is in a cache only, what was only read is the same in memory: the two columns show what was done before, and not what writing back costs.
- The memory is mapped in pages of 4 KiB. The new CPU had them all in the try before, whether it still knew them was not looked at. A task that comes to a CPU for the first time has to have one looked up for every 64 lines as well.

## Loop or sleep

Tasks on 8 CPUs want one lock again and again, do their work behind it, give it back and work outside. Turns end after 1 ms. A cell is the time for one turn with the lock: the time of the block, divided by how often all tasks together had the lock. What a task does that does not get it:

- **sleeps at once**: it goes to sleep and is woken when the lock is given back.
- **only loops**: it looks again and again and never sleeps.
- **loops for half a switch**: it looks for that long, and then it sleeps. Half a switch is half of the time until a woken task runs on the same CPU, measured in each boot: 37.4 to 55.1.
- **one loops, the others sleep**: one of those who wait looks in a loop, all others sleep.

Each of them with one queue of ready tasks for all CPUs, and with a queue for each CPU, where a CPU whose own is empty takes a task from the longest other one: "own" in the second column. A lock that is given back is free for anybody, except in the last table of this section.

With 32 tasks and outside the lock 4 times the work behind it, by the length of the work behind it:

| Who waits | Queues | 0.1 µs | 1 µs | 10 µs | 100 µs | 1 ms |
|---|---|---|---|---|---|---|
| sleeps at once | one | 358 (346 to 370) | 2.57 k (2.48 k to 2.63 k) * | 17.4 k (16.2 k to 18.8 k) * | 157 k (154 k to 162 k) | 1.41 M (1.39 M to 1.53 M) |
| only loops | one | 848 (678 to 935) | 3.88 k (3.07 k to 3.96 k) | 36.2 k (28.9 k to 37.7 k) | 418 k | 5.21 M (5 M to 5.57 M) |
| loops for half a switch | one | 281 (274 to 290) | 2.46 k (2.4 k to 2.59 k) * | 16.9 k (16 k to 17.8 k) * | 157 k (154 k to 164 k) | 1.41 M (1.4 M to 1.44 M) |
| one loops, the others sleep | one | 253 (250 to 259) | 1.6 k (1.55 k to 1.67 k) * | 12.5 k (12.2 k to 13 k) * | 128 k (127 k to 134 k) | 1.32 M (1.29 M to 1.39 M) |
| sleeps at once | own | 353 (335 to 362) | 2.56 k (2.51 k to 2.71 k) * | 17.1 k (16.2 k to 17.8 k) * | 159 k (157 k to 164 k) | 1.42 M (1.39 M to 1.44 M) |
| only loops | own | 836 (698 to 936) | 3.86 k (3.08 k to 3.92 k) | 35.8 k (28.2 k to 37.1 k) | 418 k (418 k to 436 k) | 5.13 M (5 M to 5.28 M) |
| loops for half a switch | own | 283 (270 to 290) | 2.46 k (2.4 k to 2.57 k) * | 16.9 k (16 k to 18.3 k) * | 159 k (157 k to 164 k) | 1.41 M (1.38 M to 1.49 M) |
| one loops, the others sleep | own | 256 (250 to 263) | 1.65 k (1.54 k to 1.69 k) * | 12.5 k (12 k to 13 k) * | 127 k (127 k to 131 k) | 1.31 M (1.28 M to 1.42 M) |

With 4 tasks for each CPU only looping was the slowest in all 5 lengths, with 1.43 to 3.66 times the turn of sleeping at once. "One loops, the others sleep" was the quickest, with 0.627 to 0.929 times, except with 1 ms and own queues. There a turn was 6.5 to 9.1 % shorter than with sleeping at once in 9 boots, and in one they were equal, with 0.986 and 1.01 times in its two rounds. So by the rule no difference is called. Looping for half a switch first was quicker than sleeping at once with 0.1 µs, 0.792 and 0.812 times, and from 1 µs on no difference was seen.

The rows that only loop are coarse up to 100 µs of work. The holder of the lock lost its CPU only a few times in a block of 10 ms, and then all others wait until it has one again. The time for a turn differs between the blocks of one row by a factor of 2.2 to 5.5. So no difference between the two kinds of queue is read from them. In blocks of 500 ms, with 10 µs of work, it was 42.8 µs (40.3 to 45.9 µs) with one queue and 43.1 µs (38.3 to 47.4 µs) with own ones, here 36.2 µs (28.9 to 37.7 µs) and 35.8 µs (28.2 to 37.1 µs). So it is 15 and 17 % less in the short blocks. For the other lengths of work there are no long ones. The medians of the 20 other rows that are there in both lengths were within 5 %. No block was left out because it was slow.

The same with no work outside the lock, so that every task always wants it:

| Who waits | Queues | 1 µs | 10 µs | 100 µs |
|---|---|---|---|---|
| sleeps at once | one | 2.28 k (2.23 k to 2.31 k) * | 16.8 k (16.4 k to 17.2 k) * | 119 k (117 k to 121 k) |
| only loops | one | 4.01 k (3.91 k to 5.98 k) | 35.5 k (35.1 k to 53.4 k) | 358 k (358 k to 372 k) |
| loops for half a switch | one | 2.22 k (2.17 k to 2.26 k) * | 16.6 k (16.4 k to 16.9 k) * | 118 k (116 k to 119 k) |
| one loops, the others sleep | one | 1.64 k (1.58 k to 1.71 k) * | 11.3 k (11.1 k to 11.4 k) * | 108 k (108 k to 109 k) |
| sleeps at once | own | 2.26 k (2.23 k to 2.38 k) * | 16.8 k (16.3 k to 17 k) * | 117 k (115 k to 119 k) |
| only loops | own | 3.95 k (3.74 k to 5.91 k) | 35.8 k (35.1 k to 43.4 k) | 358 k (358 k to 372 k) |
| loops for half a switch | own | 2.28 k (2.2 k to 2.31 k) * | 16.7 k (16.4 k to 17.4 k) * | 117 k (115 k to 121 k) |
| one loops, the others sleep | own | 1.69 k (1.64 k to 1.76 k) * | 11.1 k (10.9 k to 11.4 k) * | 108 k (107 k to 110 k) |

The order of the four was the same as with work outside: only looping the slowest, "one loops, the others sleep" the quickest, and between the two others no difference was seen.

With 10 µs behind the lock and 40 outside, by the number of tasks. Those with 32 are from the boots of the first table, the others from those of the second one, which have another kernel:

| Who waits | Queues | 2 tasks | 4 | 8 | 16 | 32 |
|---|---|---|---|---|---|---|
| sleeps at once | one | 27.9 k (27.6 k to 28.2 k) | 23 k (21.9 k to 23.8 k) | 16.9 k (16.4 k to 17.4 k) * | 17 k (16.7 k to 18.3 k) * | 17.4 k (16.2 k to 18.8 k) * |
| only loops | one | 26.8 k (26.7 k to 27.2 k) | 13.6 k (13.4 k to 13.7 k) | 10.9 k (10.8 k to 11.1 k) | 21.1 k (18.3 k to 24.6 k) | 36.2 k (28.9 k to 37.7 k) |
| loops for half a switch | one | 27.9 k (27.5 k to 28.4 k) | 22.3 k (21.8 k to 24.3 k) | 16.5 k (15.9 k to 17.6 k) * | 17.1 k (16.2 k to 18.3 k) * | 16.9 k (16 k to 17.8 k) * |
| one loops, the others sleep | one | 26.8 k (26.5 k to 27.1 k) | 14.4 k (14 k to 14.6 k) | 12.6 k (12.3 k to 12.9 k) * | 12.6 k (12.3 k to 13.1 k) * | 12.5 k (12.2 k to 13 k) * |
| sleeps at once | own | 28.1 k (27.5 k to 28.6 k) | 23.3 k (22 k to 24.7 k) | 17.5 k (16.1 k to 18.5 k) * | 17 k (16.1 k to 17.8 k) * | 17.1 k (16.2 k to 17.8 k) * |
| only loops | own | 27 k (26.7 k to 27.5 k) | 13.7 k (13.5 k to 14.1 k) | 10.9 k (10.8 k to 11.5 k) | 21.4 k (20.8 k to 22.6 k) | 35.8 k (28.2 k to 37.1 k) |
| loops for half a switch | own | 28 k (27.4 k to 28.2 k) | 23.1 k (21.2 k to 24.2 k) | 17 k (16.3 k to 17.9 k) * | 17.2 k (16.5 k to 18.3 k) * | 16.9 k (16 k to 18.3 k) * |
| one loops, the others sleep | own | 26.8 k (26.3 k to 27.3 k) | 14.4 k (14 k to 14.7 k) | 12.6 k (12.1 k to 13.1 k) * | 12.6 k (12.1 k to 12.9 k) * | 12.5 k (12 k to 13 k) * |

Only looping was the quickest with 8 tasks on the 8 CPUs, and the slowest from 16 on. With 2 and with 4 tasks no difference between it and "one loops, the others sleep" was seen, and with 4 both were quicker than the two others. The rows that only loop are coarse with 16 tasks as well: single blocks had 15.4 to 30.4 µs with one queue and 15.6 to 43.2 µs with own ones, and the median with one queue was 18.4 µs in the first series and 21.2 µs in the second one. With 2 tasks all four were within 5 %.

What it costs to wait, with 32 tasks, 10 µs behind the lock and 40 outside. The first three columns are counted for each turn with the lock: how often a task was woken, how many messages were sent, and how often a CPU halted. "CPU time of the waiting" is what all CPUs neither worked nor halted, in percent of the whole. "Holder lost its CPU" is how often a task lost it while it had the lock, in 1,000 turns. "Longest wait" is from asking for the lock until having it. The last two are the turns of the task that had the fewest and of the one that had the most, 100 % is an equal part:

| Who waits | Queues | wakeups | messages | halts | CPU time of the waiting | holder lost its CPU | longest wait | least part of a task | largest |
|---|---|---|---|---|---|---|---|---|---|
| sleeps at once | one | 0.995 (0.991 to 0.999) | 0.993 (0.983 to 0.999) | 1.02 (1.01 to 1.03) | 10.9 (9.9 to 13.4) % | 0 | 3.58 M (3.27 M to 4.27 M) | 80.8 (69.1 to 87.4) % | 116 (112 to 127) % |
| only loops | one | 0 | 0 | 0 | 85.5 (84.6 to 86.8) % | 10.1 (9.36 to 11.3) | > 11.2 M (8.64 M to > 11.3 M) | 71.1 (55.4 to 82.6) % | 137 (126 to 150) % |
| loops for half a switch | one | 0.995 (0.993 to 0.999) | 0.99 (0.886 to 0.998) | 1.02 (0.906 to 1.03) | 12.3 (9.22 to 19.4) % | 0 (0 to 0.177) | 3.53 M (3.24 M to 4.33 M) | 78.9 (74 to 86) % | 120 (115 to 129) % |
| one loops, the others sleep | one | 0.965 (0.949 to 0.978) | 0.945 (0.775 to 0.964) | 0.951 (0.785 to 0.97) | 16.5 (15.4 to 21.6) % | 0 | > 5.64 M (> 5.46 M to > 6.08 M) | 61.3 (53.3 to 74.9) % | 148 (135 to 178) % |
| sleeps at once | own | 0.996 (0.994 to 0.997) | 0.997 (0.991 to 0.999) | 1.02 (1.01 to 1.03) | 10.4 (9.83 to 12.4) % | 0 | 3.85 M (3 M to 4.46 M) | 80.8 (74.6 to 86.7) % | 119 (114 to 125) % |
| only loops | own | 0 | 0 | 0 | 85.9 (84.1 to 86.7) % | 10.5 (8.81 to 11.3) | > 11.3 M (> 9.3 M to > 11.3 M) | 65.2 (44.1 to 74) % | 143 (129 to 165) % |
| loops for half a switch | own | 0.996 (0.993 to 0.998) | 0.996 (0.975 to 0.998) | 1.02 (0.996 to 1.03) | 11.4 (9.35 to 14.3) % | 0 | 3.54 M (3.06 M to 3.99 M) | 81.8 (78.9 to 85.7) % | 120 (116 to 124) % |
| one loops, the others sleep | own | 0.966 (0.942 to 0.976) | 0.938 (0.657 to 0.953) | 0.946 (0.661 to 0.96) | 16.9 (15.7 to 22.4) % | 0 | > 5.63 M (> 5.48 M to > 5.76 M) | 59.8 (38.4 to 71.3) % | 155 (143 to 164) % |

Only looping took 85.5 and 85.9 % of all CPU time for waiting, the three others 10.4 to 16.9 %. The holder lost its CPU before it had given the lock back 10.1 and 10.5 times in 1,000 turns if all only loop, and otherwise at most 0.177 times in any boot.

- `>` is "more than": some waits were about as long as their block and would have been longer in a longer one, so the right number is at least this one. With "one loops, the others sleep" this is so in each of the 100 blocks: the longest wait was 0.87 to 1.01 times the block, and a block took 5.7 ms by the median. So the number in the table is the length of the block. With sleeping at once the longest wait was about half of a block.
- All but the longest wait are from the longer blocks of the next section, with 8 real CPUs: in a short one the part of a task says above all how long the block was. Where all only loop each task has a CPU only two or three times in 10 ms, and in the three other ways it had the lock about 13 or 14 times until the block ended. They come once in each boot, so a value is the median of 10 blocks. The longest wait is from short blocks, 5 in each boot. Where all only loop they took 10 to 20.2 ms. Of the 500 others 497 ended after 400 messages, and all of them took 5.21 to 10.8 ms. The longest wait has no second name, and 5 of the 12 medians in this table and the next one were more than 5 % apart in the two series, by a factor of up to 1.16.
- In the CPU time of the waiting are the gaps in which a CPU was taken away: where all 8 only computed that was 3.7 % of the time, over all these boots together. What a slower CPU took longer for its work is in it as well. KVM looks in a loop itself after a halt, so for the computer underneath it is more.

Who gets the lock when it is given back, if all who wait sleep at once. It can be free for anybody who comes, also for a task that has just asked and never slept. It can be handed over to the one that has waited longest, which then has it before it runs. Or it is free, but handed over to a task that was woken once and came too late. 32 tasks, 4 times the work outside:

| Given back | Queues | one turn, 1 µs | 10 µs | 100 µs | messages for each turn, 10 µs | longest wait, 10 µs |
|---|---|---|---|---|---|---|
| free for anybody | one | 2.57 k (2.48 k to 2.63 k) * | 17.4 k (16.2 k to 18.8 k) * | 157 k (154 k to 162 k) | 0.977 (0.962 to 0.988) | 3.58 M (3.27 M to 4.27 M) |
| handed over after one wakeup in vain | one | 2.89 k (2.82 k to 3.04 k) * | 17.6 k (16.5 k to 18.4 k) * | 157 k (154 k to 162 k) | 0.976 (0.973 to 0.983) | 1.06 M (837 k to 1.11 M) |
| always handed over | one | 3.23 k (3.02 k to 3.34 k) * | 19 k (18.1 k to 20.2 k) * | 162 k (159 k to 167 k) | 0.995 (0.971 to 0.998) | 754 k (681 k to 868 k) |
| free for anybody | own | 2.56 k (2.51 k to 2.71 k) * | 17.1 k (16.2 k to 17.8 k) * | 159 k (157 k to 164 k) | 0.98 (0.973 to 0.983) | 3.85 M (3 M to 4.46 M) |
| handed over after one wakeup in vain | own | 2.9 k (2.83 k to 3.06 k) * | 17.5 k (16.6 k to 18.1 k) * | 158 k (154 k to 164 k) | 0.981 (0.976 to 0.985) | 1.02 M (869 k to 1.09 M) |
| always handed over | own | 3.19 k (3.11 k to 3.35 k) * | 18.9 k (18.1 k to 19.6 k) * | 163 k (159 k to 179 k) | 0.995 (0.99 to 0.995) | 754 k (658 k to 859 k) |

With 1 µs behind the lock always handing over made a turn 1.26 and 1.25 times as long as leaving the lock free, with one queue and with own ones, and handing over after one wakeup in vain 1.13 and 1.14 times. With 10 µs the only difference that was seen is always handing over with own queues, 1.1 times, and with 100 µs there was none. The longest waits have no second name to compare with. In the single boots they were 3 to 4.46 ms with the lock free, 837 µs to 1.11 ms with handing over after one wakeup in vain, and 658 to 868 µs with always handing over.

## Fewer real CPUs

The 8 CPUs of the kernel ran on 4 real ones, and the same rows once more on 8. So with 4 at most half of the CPUs of the kernel run at any moment, and the kernel cannot see which. Where all 8 only computed, 52 % of their time was missing on 4 and 3.7 % on 8, in gaps of 446 µs and 17.2 µs on average, each over all boots together.

A block with a lock ends here after 500 ms or 5,000 messages, and not after 10 ms or 400, because a CPU is taken away for a long time at once. 340 of the 560 ended after the messages, and they took 61.7 to 239 ms. A block comes once in a boot, so there a value is the median of 10 blocks. Some blocks ended late, 13 of the 220 that ended by their time by more than 5 ms, all of them on 4 real CPUs. The latest two, where 8 tasks only loop on 4 real CPUs, were 665 and 258 ms late. The time for a turn is calculated with the real length. Why they were late was not looked at.

The numbers on 4 and on 8 are from different boots and stand beside each other. They are not compared by the rule at the top.

A task wakes another one, with a queue for each CPU. The other CPU looks for a task in a loop, or has halted for some time. Measured is the time from the call until the woken task runs:

| The other CPU | until it runs, on 4 | on 8 | 90 of 100, on 4 | on 8 |
|---|---|---|---|---|
| looks in a loop | 155 (145 to 165) | 148 (140 to 170) | 190 (170 to 205) | 198 (160 to 235) |
| has halted for 50 µs | 14.5 k (14.2 k to 18 k) | 15.7 k (14.4 k to 17.1 k) | 19.7 k (18.2 k to 60.9 k) | 21 k (19.8 k to 23.2 k) |
| has halted for 5 ms | 64.9 k (54.7 k to 70.1 k) | 67.6 k (58.7 k to 74.9 k) | 85.7 k (77.7 k to 93.4 k) | 86.8 k (83.6 k to 105 k) |

The boots on 4 and on 8 overlap in every row. Only two CPUs of the kernel take part in these rows.

Tasks want one lock again and again, with 10 µs of work behind it and 40 outside. Who does not get it sleeps at once, only looks in a loop, looks for half of the time of a switch and then sleeps, or looks in a loop only if nobody else does and sleeps otherwise. "One" is one queue of ready tasks for all CPUs, "own" is one for each CPU. The cell is the time for one turn with the lock:

| Who waits | Queues | 8 tasks, on 4 | on 8 | 32 tasks, on 4 | on 8 |
|---|---|---|---|---|---|
| sleeps at once | one | 22.5 k (21.4 k to 30.2 k) * | 16.9 k (15.9 k to 17.5 k) * | 22.2 k (21.1 k to 23.9 k) * | 17 k (16.2 k to 18.1 k) * |
| only loops | one | 15.8 k (14.7 k to 18.3 k) | 10.9 k (10.7 k to 11.7 k) | 50.4 k (44.9 k to 56.2 k) | 42.8 k (40.3 k to 45.9 k) |
| loops for half a switch | one | 22.6 k (21.7 k to 23.3 k) * | 16.7 k (15.9 k to 18 k) * | 22 k (21.2 k to 23 k) * | 17.5 k (16 k to 22.7 k) * |
| one loops, the others sleep | one | 14.6 k (14.3 k to 15.5 k) | 12.5 k (11.7 k to 12.9 k) * | 14.5 k (14.2 k to 15 k) | 12.2 k (11.8 k to 14.2 k) * |
| sleeps at once | own | 22 k (21 k to 23.5 k) * | 16.9 k (16.4 k to 19.6 k) * | 22.3 k (21.9 k to 23.6 k) * | 17.1 k (16.3 k to 18.5 k) * |
| only loops | own | 16.8 k (15.2 k to 23.6 k) | 10.9 k (10.6 k to 11.8 k) | 56.9 k (53.1 k to 61.9 k) | 43.1 k (38.3 k to 47.4 k) |
| loops for half a switch | own | 22.2 k (21 k to 23.1 k) * | 16.6 k (15.8 k to 18.5 k) * | 22 k (21.2 k to 23.3 k) * | 16.8 k (16.4 k to 17.8 k) * |
| one loops, the others sleep | own | 14.9 k (14.6 k to 15.1 k) | 12.3 k (12.1 k to 12.8 k) * | 15 k (14.5 k to 16 k) | 12.4 k (11.9 k to 14 k) * |

In every row the median was higher on 4 real CPUs than on 8. With 32 tasks the order of the four was the same on both: "one loops, the others sleep" the quickest, only looping the slowest, and no difference between the two others. With 8 tasks it was not. On 8 real CPUs only looping was quicker than both ways that sleep, and with one queue also than "one loops, the others sleep". On 4 it was not told apart from sleeping at once, and "one loops, the others sleep" was quicker than both ways that sleep, and with own queues also than only looping, 0.874 times.

The same lock with 32 tasks that all sleep at once if they do not get it. Given back it is free for anybody, or it is always handed over to the one that has waited longest. In the lower half 8 of the 32 tasks never ask for the lock. They only compute, and give up after every 20 µs of work, so no CPU halts for long. One turn with the lock:

| Given back | Queues | tasks that only compute | on 4 | on 8 |
|---|---|---|---|---|
| free for anybody | one | none | 22.2 k (21.1 k to 23.9 k) * | 17 k (16.2 k to 18.1 k) * |
| always handed over | one | none | 23.7 k (22.6 k to 25.4 k) * | 18.2 k (17.4 k to 21.2 k) * |
| free for anybody | own | none | 22.3 k (21.9 k to 23.6 k) * | 17.1 k (16.3 k to 18.5 k) * |
| always handed over | own | none | 24.4 k (23.2 k to 26.9 k) * | 18.8 k (17.9 k to 28.6 k) * |
| the same under a second name | own | none | 23.4 k (22.3 k to 25 k) * | 18.6 k (18.1 k to 19.6 k) * |
| free for anybody | one | 8 | 30.5 k (28.1 k to 37.5 k) | 16.1 k (15.3 k to 17.7 k) |
| always handed over | one | 8 | 45.5 k (42.9 k to 49 k) | 22.1 k (21.7 k to 23.4 k) |
| free for anybody | own | 8 | 28.8 k (27 k to 32.3 k) | 16.3 k (15.7 k to 17.9 k) |
| always handed over | own | 8 | 647 k (275 k to 1.04 M) | 27.3 k (26 k to 33.6 k) |
| the same under a second name | own | 8 | 684 k (241 k to 914 k) | 27.9 k (26.1 k to 31.8 k) |

With tasks that compute and own queues a turn took 21.4 (10.2 to 37.5) times as long with always handing over as with the lock free on 4 real CPUs, and 1.7 (1.58 to 2.14) times on 8. With one queue it was 1.5 (1.17 to 1.59) and 1.4 (1.24 to 1.44) times. There is no second name for that, so these two are only shown.

Always handed over, with tasks that compute, a turn took 14.9 (5.83 to 23.2) times as long with own queues as with one queue on 4 real CPUs, and 1.25 (1.12 to 1.52) times on 8. Without them no difference was seen, neither on 4 nor on 8. Only the order of magnitude counts of the two rows on 4: between all their boots a turn took from 241 µs to 1.04 ms, and the first of them had 814 µs in the first series and 628 µs in the second one.

Conclusion from the code, for which no source was found: a lock that is handed over lets one certain task be the next. With own queues that one is in the queue of one certain CPU. If each CPU has a task that computes, none runs out of work and takes it from there, so all wait as long as the machine does not run that one CPU. With one queue any CPU can take it. Which CPU was away was not looked at.

32 tasks of different length are started on the first CPU, the short ones first, as in "Work that comes unevenly". Measured is the time until all are done, divided by the best possible with 8 CPUs that are all there and as fast as the fastest one. So on 4 it cannot be below 2. With one queue each CPU takes the next task. All other ways have a queue for each CPU: nobody moves a task (fixed), a CPU whose queue is empty takes one or half of the longest other one (taking), each CPU compares its queue with the longest one after every 4 turns (evening out), or taking one and evening out together (both):

| Way | on 4 | on 8 |
|---|---|---|
| one queue | 2.44 (2.32 to 2.59) | 1.33 (1.3 to 1.4) |
| the same under a second name | 2.44 (2.16 to 2.53) | 1.32 (1.3 to 1.55) |
| fixed | 8.43 (8.36 to 8.62) | 8.51 (8.34 to 8.66) |
| taking one | 2.44 (2.25 to 2.59) | 1.46 (1.44 to 1.59) |
| taking half | 2.38 (2.31 to 2.55) | 1.33 (1.25 to 1.51) |
| evening out | 2.45 (2.37 to 2.58) | 1.56 (1.5 to 1.62) |
| both | 2.41 (2.3 to 2.52) | 1.37 (1.34 to 1.5) |

On 4 real CPUs all ways that move tasks were between 2.38 and 2.45, so 1.19 to 1.23 times the best that 4 can do, and no difference between any two of them was seen. On 8 none was seen here either: there are 2 rounds in a boot and not 5 as in "Work that comes unevenly", and the second name was further away. The closest was evening out against one queue, 1.17 times, where the two names were up to 1.18 apart. "Fixed" uses one CPU only and took as long on 4 as on 8.

## How it was measured

- In a round each way has its turn once, in an order that is drawn anew for each round. There are 5 rounds in a boot. For locks with 1 ms of work and for the shares of 3 tasks it is 2, for the shares of 9 tasks 1. In "Fewer real CPUs" it is 5 for waking, 2 for the uneven work and 1 for the locks. Two ways are compared within a round.
- What several CPUs do goes on for 10 ms, and what they have done is counted. With work of 1 ms it is 50 or 100 ms, for the locks in "Fewer real CPUs" up to 500 ms and for the shares 1 s. Uneven work goes on until all of it is done. What is measured one by one has 1000 or 2000 tries in a boot, and fewer where one takes long, at least 50. "90 of 100" is taken from all tries of a boot.
- The clock moves in steps of 10, and two looks at it directly one after the other take 20. That is in everything that was measured one by one.
- The multiplications of the work wait for each other. How long they take was measured before each round with all 8 CPUs busy, and it counts as long as the fastest of them took for it. Only the limit with 2 and 4 CPUs and one task alone have a measurement of their own, with as many CPUs busy as in the row. In "Fewer real CPUs" it was measured once, before the first round. Where most CPUs halt, as in some rows with locks, it can be done sooner. In each turn with a lock one word behind it is read and written as well.
- What begins on one CPU and ends on another one was measured there and back and halved, because the clocks of two CPUs differ. How far was looked at before the first block and after the last one: there they were up to 631 apart, 119 by the median. In between it can be more. In one boot two of them were at least 526 apart during one round, and the two looks of that boot said 90 and 120.
- In the tables about locks a block ends after 400 messages or after its time, whichever comes first. The shortest row with `*` took 1.7 ms. Of the 3,308 blocks of 10 ms that ended by their time, without those for the longest wait, 21 were more than 1 ms late, the latest 15.5 ms. The time for a turn is calculated with the real length. In "Fewer real CPUs" it is 5,000 messages, and the shortest row took 64.5 ms.
- All boots of a kind had the same kernel, so where its code lies was the same in all of them. What that can do is seen only between the two names of the same way. There were five kernels, one for both parts of "Fewer real CPUs" and one for each other kind. Numbers from different ones stand beside each other in "Loop or sleep": in the table by number of tasks, between the longest wait and the other columns of what it costs to wait, and between blocks of 10 and of 500 ms.
- Before and after each round all 8 CPUs only compute, for 2 ms. In "Fewer real CPUs" they do so for 500 ms, before the first round and after the last one, and what was missing in the first of the two stands there. In the other boots 5 to 6.6 % were missing, over all boots of a kind together, in 5.4 to 8.6 gaps of more than 2 µs for each ms: there the CPU was taken away. Other rows have the same in them.
- In 26 of 200 blocks in which all 8 CPUs only computed, at least one of them had less than 90 % of the speed of the fastest one, and in 3 of 50 with 4 and 1 of 50 with 2. The slowest of all had 79.9 %. Such a block takes 2 ms, and the speed is that of the median piece of 10 µs, so single gaps do not change it. In the other rows this was not measured and is not taken out: work can take longer there in the same way. Why was not looked at.
- What was measured one by one and is short had two states, about a quarter apart. The slower one was in 57 of 200 rounds for the sender of a message, and in 37 of 100 for 32 KiB without a move. 14 of these 94 rounds had a slow CPU in the block before, in which all only computed. Of the other rounds 34 of 206 had one too, so no connection is seen, though the step is as large as that of the slow CPUs.
- 2 boots were left out and made again because more than 5 % of the time was taken away. No round was made again. That would happen if the speed of the fastest CPU before and after differed by more than 5 %, or if something that is judged by a time was wrong, such as more work than time.
- In 53 of 522 rows the medians of the two series were more than 5 % apart, in 20 more than 10 %. The furthest were "moved, only read" with 4 MiB, by a factor of 1.69, and always handing over with own queues on 4 real CPUs with tasks that compute, 1.3. By the first series alone 28 of the 461 comparisons of two ways that `tools/join.py` makes with a second name in the group would have come out otherwise, by the second one alone 12. The limit is compared by the time of a turn there, and not by the part that is work.
- Nothing else was built or measured at the same time.
- The kernel does not know which of its CPUs share a core or a cache in the real machine, and that can change while it runs.

## Not explained

- Why a message arrives later at a CPU that computes than at one that has halted for 50 µs, and why it takes 6.58 times as long after 5 ms of halting as after 50 µs, and waking a task 4.08 times. The source of KVM shows what is different ([notes](wakeups.md#in-a-virtual-machine)): a CPU that computes has to leave the guest first. For one that has just halted KVM still looks in a loop, and after a longer halt its thread sleeps and has to be woken. Whether this is the reason was not measured.
- Why with 4 MiB, and less often with 1 MiB, passes over the memory take several times as long in some blocks, also without a move.
- Why some CPUs compute at about 80 % of the speed of the others for a while, and why what is short and measured one by one has two states a quarter apart.
- Why one queue, the same way under two names, had 80.3 and 70.4 % of work with 1 µs of it and 8 CPUs.
- Why the CPU that had the most turns had 161 and 139 % of an equal part under these two names, if tasks only give up.
- Why a turn with a lock that is always handed over differs so much between the boots, with own queues, tasks that compute and 4 real CPUs: the longest was 3.78 and 3.8 times the shortest under its two names.
