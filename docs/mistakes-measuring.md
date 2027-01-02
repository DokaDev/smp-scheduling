<!-- SPDX-License-Identifier: GPL-2.0-or-later -->
# Mistakes put into the measuring part of the kernel

2027-01-02. One at a time, 21 of them, 20 were noticed. Each is a boot with 8 CPUs and that one change, without KVM: a kernel with a mistake in it never ran with KVM. Those in the rest of the kernel are in [mistakes-kernel.md](mistakes-kernel.md).

- "Rows" are lines FAILED: a row of a round that was not as expected. How many rows a run has: pairs 529, shares 779, locks-a 383, locks-b 393, fewer 103. In state A pairs had 319.
- A to E are states of the measuring part, one after the other. E is commit ab3e524, the others are not in the repository. What ran in an earlier one was not run again in E, if E is not named.
- "By time" are rows that are refused because of a time and not because of a count. Without KVM that is switched off, as times have no meaning there. In the boots where it says so it was switched on.

## Noticed

| | Mistake | Run | Noticed by | Not noticed, and why | State |
|---|---|---|---|---|---|
| 1 | each 3000th message is not sent | pairs | the run does not end, the report names two CPUs in a MESSAGE row | | A |
| 2 | each 3000th message is counted twice and sent once | pairs | 7 rows, messages sent and received | | A |
| 3 | each 3000th message is sent twice and counted once | pairs | 6 rows, the same | | A |
| 4 | the rate of the clock is 1 % too high from the beginning of the measurements | pairs | RATES_AT_THE_END, off by 10,004 millionths | no row | A |
| 5 | CPUs halt for 50 us where the row says 5 ms | pairs | 22 rows, the shortest halt | | A |
| 6 | a row has the name of another way | pairs | in B the compiler refuses it | in A the two boots with it were good, one for each direction. In B only one direction was tried | A, B |
| 7 | the row in which a CPU loops has one that halts | pairs | 16 rows, halts for each wakeup | | A |
| 8 | the watched form of a way is measured | pairs | in B the compiler refuses it | in A the boot was good | A, B |
| 9 | turns end after 1 ms where they have no end | pairs | 8 rows, halts and moves, and then the run does not end | | A |
| 10 | one message of a CPU to itself is not sent | pairs | 6 rows | | B |
| 11 | more than one task loops where only one may | locks-b in C, locks-a in E | C: 168 rows. E: 18 rows, all of LOCK_LONGEST | E does not count it in the other rows of LOCK, as counting costs time there | C, E |
| 12 | `loops` stops looking after 50 us and sleeps | locks-b | 75 rows | | C |
| 13 | half of the work behind the lock is left out | locks-b | E, by time: 169 lines in 19 of 70 rows. The same boot without the mistake: none of LOCK | C, not by time: the boot is good. The other 51 rows in E: giving the lock to the next one takes time too, so a turn with half of the work took 0.88 times the whole work or longer | C, E |
| 14 | the block does not end when it has sent what it may | locks-b | 102 rows | | C |
| 15 | the lock is given back before the number behind it is written | locks-b | 667 rows, two tasks had the lock together | | C |
| 16 | the row in which the lock is always handed over does not do that | locks-a | the compiler refuses it | | C |
| 17 | one call in 500 is not sent | locks-b | the run does not end, the report names a CPU that waits for the start | | C |
| 18 | one task is not started | shares | 84 rows of UNEVEN | | C |
| 19 | the time before each tenth switch is not counted | shares | E: 19 of the 21 rows of SHARES after 1,000 ms, the sum of the times of all tasks | the rows after 100 ms, they have no check of their own. C had no check of the sum. 34 rows were refused there for another reason, which right kernels had too | C, E |
| 20 | a task number is taken already | fewer | 14 rows of UNEVEN, in each of the 7 ways: not all tasks have ended | | E |

## Not noticed

| | Mistake | Run | Why | State |
|---|---|---|---|---|
| 21 | in UNEVEN every second task does half of its work, and counts all of it | shares | also not by time. Refused is what is faster than the best that is possible, 27.5 ms. Two of the four longest tasks have odd numbers and still take 25 ms each. Only in `fixed` the time is clearly shorter: 6.9 and 6.4 times the best, 8.1 and 8.2 in a boot without the mistake | C, E |

## What a right kernel can meet

Nothing is wrong here, and no row may be refused for it.

| | What happens | Run | What came out | State |
|---|---|---|---|---|
| a | the last task of each block calls all other CPUs twice | shares | D: no row refused. C: 138 rows, "not as many messages came as were sent". Two calls that meet are one interrupt | C, D |
| b | no round is quiet, so each one is made again as long as there is room | shares | no row refused, 42,998 ms and 8,498 messages. The limits are 45,000 and 190,000 | E |
| c | the same | locks-b | no row refused, 21,104 ms and 178,032 messages | E |
| d | rows are refused by time without KVM too | locks-b | no row of LOCK refused. 3 of CONTROL: two looks at the clock are too far apart, and 100 multiplications do not take 100 times as long as one | E |
| e | one task of SHARES gives its CPU away after each 10 us | shares | no row refused. Its share after 1,000 ms falls from 99 % to 4 % with one queue, and from 97 to 99 % to 20 % where queues are evened out (3 tasks on 2 CPUs). Without moves it stays at 75 %, as another task has that | E |

Put in, but it was not shown that it had an effect, so these say nothing:

- a timer comes after half of its time in the pause between two blocks, with the pause of B and with that of A
- one CPU takes each 97th call 200 ms late, with limits of 500 and 100 ms for a lost one
