<!-- SPDX-License-Identifier: GPL-2.0-or-later -->
# Mistakes put into the kernel

2027-01-01. One at a time, 35 of them, 32 were noticed. Each is a boot of the kernel with that one change, without KVM: a kernel with a mistake in it never ran with KVM. Those in the library are in [mistakes.md](mistakes.md).

- "Lines" are tries that were not as expected. The names in capitals are those that the kernel prints.
- A lost call is a CPU that halts although a message was due to it. How that is seen: [wakeups.md](wakeups.md#a-lost-wakeup-that-looks-only-slow).
- `plain`, `stacks`, `queues` and `sleeping` are the runs of `tools/boot.sh`, `plain` is the one without a name.
- In brackets behind the number of boots: the commit into which the mistake was put. 2ff7c7f− is the state shortly before that commit. 18 and 25 to 31 ran shortly before 1e4301a, the locks were the same.

What this does not say:

- Most rows are one boot for each run. Whether a mistake is noticed every time is not known. 12 was noticed in one of two boots of the same run.
- Older rows were not run again after later changes of the tries.
- How bad a mistake is. Once a line is refused, the ways that are not watched are not tried any more, so the numbers of lines cannot be compared between rows.
- The mistakes that were put into the first two states of the kernel are not in the table.

## Noticed

| | Mistake | Noticed by | Not noticed, and why | Boots |
|---|---|---|---|---|
| 1 | the timer takes twice the time | SLEEPS_UNTIL, WOKEN_BY_INTERRUPTS, REGISTERS, BEFORE_THE_HALT: 9 lines in plain, 16 in stacks, 39 in queues | | 3 (2ff7c7f) |
| 2 | both measurements of the clocks are 5 % too high | RATES_AT_THE_END, off by 49,972 millionths | no try was made in this boot | 1 (ca2442b) |
| 3 | `change_by` reads its CPU before interrupts are off | STEPS with the own timer, the run does not end | | 2 (ca2442b, 1e4301a) |
| 4 | the calls for the end of a task are dropped | GIVES_UP: 1 line in plain, 3 in stacks | | 2 (ca2442b) |
| 5 | a way is left out of the list | the number of tries: 26, and 35 should be | | 1 (ca2442b) |
| 6 | `both` never compares its queues | SHARES, 1 line: no move, 4 to 167 in right kernels | | 1 (2ff7c7f) |
| 7 | each message is sent twice | WAKER_GOES_ON, 1 line | | 1 (ca2442b) |
| 8 | a CPU halts with its timer set | ALONE, 4 lines | | 1 (ca2442b) |
| 9 | one task gets little time: a turn of its is over at once | the limit of times in a row that have passed stops the kernel | SHARES was not reached | 1 (ca2442b) |
| 10 | the same, milder: that task gets short turns | REGISTERS, 6 lines, turns are too short. The boots did not reach their end, 61 of 233 tries | SHARES: the smallest part was 0.06 to 0.09 of the largest where the mistake had an effect, the limit is 0.05 | 2 (ca2442b, 2ff7c7f) |
| 11 | calls are dropped if the timer also ends the turn | MIXED, by lost calls: 11 lines in stacks, 10 in queues | plain: it had no effect, 0 times in the boot that counted | 2 (2ff7c7f−) and 2 in plain (2ff7c7f−, 2ff7c7f) |
| 12 | only the first one of several calls is sent | SLEEPS_UNTIL and MIXED, by lost calls: 3 lines in stacks, 5 in queues | plain: 1 line in one of two boots. It had 70 effects in the boot that noticed it | 2 (2ff7c7f−) and 2 in plain (2ff7c7f−, 2ff7c7f) |
| 13 | the calls of `left` are dropped | by lost calls: 27 lines in stacks, 14 of 17 in plain. In queues a run does not end | | 3 (2ff7c7f) |
| 14 | the calls of the timer are dropped | TIMER_CALLS and SLEEPS_UNTIL, by lost calls: 8 lines in plain | | 1 (2ff7c7f) |
| 15 | one message in 8 is not sent | 18 lines in plain, 14 by lost calls. In stacks and queues a run does not end | | 3 (2ff7c7f−) |
| 16 | one message in 100 is not sent | 9 lines in plain, 10 in stacks, 6 in queues. In the last two a run does not end | | 3 (2ff7c7f−) |
| 17 | one message in 400 is not sent | 8 lines in plain, 24 in stacks, 18 in queues | | 3 (2ff7c7f−) |
| 18 | one single message is not sent, in LOOPS_THEN_SLEEPS | the limit of 4,000 ms for a try, 4,301 ms | nothing else: the CPU wakes by itself when its timer has run out, and nobody watches this try | 1 (1e4301a) |
| 19 | the divider of the timer is not written on the other CPUs | CPUS, the ratio of the clocks is off by 1,000,000 millionths | | 1 (2ff7c7f−) |
| 20 | one CPU comes late, and another one takes nothing | MIXED, 1 line | | 1 (2ff7c7f−) |
| 21 | the clock of one CPU is 200 us behind | SLEEPS_UNTIL, 2 lines: tasks wake too early, and one line says by 186 us that another clock is behind | | 1 (2ff7c7f−) |
| 22 | a report begins when the boot is over | REPORT_LOST | | 1 (2ff7c7f−) |
| 23 | the first lines are wrong, and the kernel takes itself for one with KVM | it makes no try and says that it is not good | | 1 (2ff7c7f) |
| 24 | a wakeup is lost while two CPUs wake the same task | STEPS, 1 line | | 1 (2ff7c7f) |
| 25 | giving a lock back wakes nobody | ADDITIONS, all tasks wait for each other | | 1 (1e4301a) |
| 26 | giving a lock back: the calls are dropped | ADDITIONS 12 lines, all by lost calls, and STEPS 2 | | 1 (1e4301a) |
| 27 | the lock that hands over after one wakeup in vain never does | ADDITIONS, 10 lines: up to 109 sleeps for one turn, 2 are allowed | | 1 (1e4301a) |
| 28 | the holder of a lock always looks as if it runs | LOOPS_THEN_SLEEPS, 1 line: 20,614 looks, 40 are allowed | | 1 (1e4301a) |
| 29 | a task notes that it waits for a lock before the list is locked | ADDITIONS, all tasks wait for each other. STEPS `takes_a_lock` too when it runs first, it does not end | | 2 (1e4301a) |
| 30 | the note that somebody waits goes away while others still wait | ADDITIONS, the run does not end. STEPS `gives_a_lock_back` too when it runs first | | 2 (1e4301a) |
| 31 | waiting for the end of a task is noted in two steps | STEPS `waits_for_the_end`, which does not end. The steps ran first here | | 1 (1e4301a) |
| 32 | in the try itself: the third task does not keep the CPU when the timer has taken it from the first one | STEPS with the own timer: 171 of 232 places where calls come back at once, 10 of 14 in `gives_up` | | 1 (1e4301a) |

## Not noticed

| | Mistake | Why | Boots |
|---|---|---|---|
| 33 | `act` reads its CPU before interrupts are off | no effect in the calls that the steps go through | 2 (ca2442b, 1e4301a) |
| 34 | the timer comes 2 % too early | 3 timers of 23,091 came early. Without KVM interrupts come late by themselves, by 4 us at least, and that hides 2 % of all but long times. It does no harm: the handler sees that the time has not come and sets the timer again, so no task wakes too early | 1 (ca2442b) |
| 35 | the calls that `put_down` keeps are dropped | it had an effect twice in a whole boot of queues | 2 (2ff7c7f−, 2ff7c7f) |

## What a right kernel can meet

Nothing is wrong here, and no try may say so. Before and now: what the tries said before and after they were changed for it.

| | What happens | Before | Now | Boots |
|---|---|---|---|---|
| a | a task is held for 70 ms before its wakeup | called lost at 4 places | 89 of 89 | 1 (ca2442b) |
| b | a CPU is held for 60 ms behind each 64th halt | called lost, 7 and 5 lines in two boots | 155 of 155 | 1 (ca2442b) |
| c | a CPU is held for 60 ms in the handler, before the end of the halt is noted | not run | 155 of 155 | 1 (ca2442b) |
| d | each fourth measurement of the clocks is 5 % too high | not run | the right rate is taken | 1 (ca2442b) |
| e | a CPU is held for 2 ms at the end of three of four measurements | a rate 4 % too high is taken, and the boot is good | the right rate, after 4 measurements | 1 (2ff7c7f) |
| f | the rounds of WAKER_GOES_ON are slow | ends after 3,281 rounds | ends after 5,000 | 1 (2ff7c7f−) |
| g | a timer comes 60 ms late | called lost, 2 lines | 89 of 89 | 1 (2ff7c7f−) |
| h | a task is away for 60 ms while two CPUs wake the same one | called lost at 13 of 104 places | late at 13, lost at none | 2 (2ff7c7f) |
