# Mistakes put into the library

2027-01-02, commit 4ccb653. One at a time, 142 of them, by `tests/mistakes.py`. They are in the lists, the waiting, the locks that sleep and the scheduler. Those in the kernel are not among them.

Each one counts for the first test that noticed it, in this order:

| Test | Noticed | What it does |
|---|---|---|
| comparison | 104 | the same steps in a second, slow version that was written from the rules, one step after the other |
| place | 3 | looks what others find while a CPU is about to take a lock |
| chance | 5 | how many turns lie between two comparisons of the queues |
| claims | 1 | two CPUs wake tasks at the same time |
| all orders | 24 | all orders of the steps of 2 or 3 CPUs, in small cases, with the memory of x86. One of them (77) did not come to an end: it used up 2 GiB, and without the mistake it does not |
| nobody | 5 | they change nothing that a caller could see |

What this does not say:

- How many of the 104 the explorer of all orders would notice too. It was asked only if nobody else had noticed.
- Anything about the cases that take long, and little about the ways that take half of the tasks or the newest one: the script leaves both out of the explorer, except for two small cases that take half. The comparison has these ways. For mistakes in the waiting and in the locks the explorer runs only the parts that use them.
- Anything about orders of memory that are too weak. The explorer makes 21 of them weaker in each of its runs, and all 21 go wrong. Two it does not make weaker, `orders()` in `tests/explorer/cases.rs` says why.
- That there are no others. These are the ones that somebody thought of, 89 of them in the scheduler.

At commit 399256e nobody noticed 111 and 121. Since then there is a test for each. 121 needs two CPUs at the same moment, which the comparison does not have. 111 needs two CPUs that have halted while a third one moves three tasks or more, and the sequences of the comparison did not come to that. At that commit none of the cases of the explorer that ran noticed either of them. Now it is not asked any more.

"Does not end" (5, 60): the comparison used up 90 s of processor time. Without a mistake nothing took more than 19 s.

In the tables, `one-queue-1-4` is the comparison with one queue, 1 CPU and 4 tasks. The ways have the names of the [plan](plan.md).

## Lists

| | Mistake | Noticed by | First case, or why nobody noticed |
|---|---|---|---|
| 1 | append: the one before does not know the new one | comparison | `one-queue-1-4` |
| 2 | append: the new one does not know the one before | comparison | `one-queue-1-4` |
| 3 | prepend: into an empty list, the end is not noted | comparison | `one-queue-2-3` |
| 4 | prepend: the one behind does not know the new one | **nobody** | no effect: only the lock that hands over after one wakeup in vain puts a task at the front. As long as one stands there, the lock is held until that one gets it, so nobody behind it takes itself out |
| 5 | take_first: follows the old link of the only one | comparison | does not end |
| 6 | take_last: the only one stays the first | comparison | `taking-newest-2-3` |
| 7 | take_out: the one behind keeps the old link | comparison | `one-queue-2-3` |
| 8 | take_out: the one before keeps the old link | comparison | `one-queue-3-10` |
| 9 | take_out: does not see that it is the last | comparison | `one-queue-1-4` |
| 10 | take_if: does not look at the last one | comparison | `passed-over-1-4` |

## Waiting

| | Mistake | Noticed by | First case, or why nobody noticed |
|---|---|---|---|
| 11 | enter_unless: into the list a second time | comparison | `one-queue-1-4` |
| 12 | enter_unless: who comes again waits behind all others | comparison | `one-queue-1-4` |
| 13 | enter_unless: who comes again is like a new one | comparison | `one-queue-1-4` |
| 14 | enter_unless: stays in the list when it need not wait | comparison | `one-queue-2-3` |
| 15 | enter_unless: looks before it has the lock | all orders | `waiters/at once` |
| 16 | leave: always says that it was there | comparison | `one-queue-2-3` |
| 17 | leave: stays in the list | comparison | `one-queue-1-4` |
| 18 | wake_first: the one that came last | comparison | `one-queue-1-4` |
| 19 | wake_first: the task is still noted | comparison | `one-queue-1-4` |
| 20 | wake_first: everybody was woken before | comparison | `one-queue-1-4` |
| 21 | wake_first: tells after the lock | all orders | `sleeping/free, both take it twice` |
| 22 | wake_all: only one | comparison | `one-queue-1-4` |
| 23 | wake_all: until nobody waits | **nobody** | no effect: ends later, or not at all if tasks come back faster than they are woken, which no program here does |
| 130 | ends in a list, and nobody says it | all orders | `wrong/ends in a list` |
| 131 | ends after it was woken for a lock, and nobody says it | all orders | `wrong/woken by a lock, ends` |
| 132 | forget: also what is noted for another list | all orders | `wrong/takes a lock while it is in a list` |

## Locks that sleep, and counts

| | Mistake | Noticed by | First case, or why nobody noticed |
|---|---|---|---|
| 24 | take: always the long way | all orders | `wrong/takes a lock while it is in a list` |
| 25 | try_take: does not read first | **nobody** | no effect: only slower, a locked instruction although somebody has it |
| 26 | try_take: a read and a write | all orders | `sleeping/free, 2 tasks` |
| 27 | handed over: does not look whether somebody waits | comparison | `one-queue-1-4` |
| 28 | handed over: without the note that others wait | comparison | `one-queue-1-4` |
| 29 | handed over: nobody gets it | comparison | `one-queue-1-4` |
| 30 | after one: is never handed over | comparison | `one-queue-1-4` |
| 31 | after one: who was woken is not noted | comparison | `one-queue-1-4` |
| 32 | after one: the others in the list are forgotten | comparison | `one-queue-1-4` |
| 33 | after one: who got it still comes first the next time | comparison | `one-queue-1-4` |
| 34 | free: the note is lost when it is given back | comparison | `one-queue-1-4` |
| 35 | free: the note goes with the first one | comparison | `one-queue-1-4` |
| 36 | free: the note is never taken away | **nobody** | no effect: only slower, from then on everybody takes the long way |
| 37 | free: the next holder goes with the note | all orders | `sleeping/free, both take it twice` |
| 38 | take: does not see that it was handed over | comparison | `one-queue-1-4` |
| 39 | take: whoever takes it takes the note away | comparison | `one-queue-1-4` |
| 40 | take: sleeps without a note in the lock | comparison | `one-queue-1-4` |
| 41 | take: sleeps if somebody changes it meanwhile | all orders | `sleeping/free, 2 tasks` |
| 42 | count, take: takes what is not there | comparison | `one-queue-1-4` |
| 43 | count, take: does not count | comparison | `one-queue-1-4` |
| 44 | count, give: one at most | comparison | `one-queue-1-4` |
| 135 | free: anybody can give it back | all orders | `wrong/free, one gives it back that does not have it` |
| 136 | handed over: anybody can give it back | all orders | `wrong/handed over, one gives it back that does not have it` |
| 139 | take_if_free: whoever takes it takes the note away | comparison | `one-queue-1-4` |
| 140 | take_if_free: only if nobody waits | comparison | `one-queue-1-4` |
| 141 | take_if_free: writes although somebody was quicker | all orders | `sleeping/free, one goes before who waits` |
| 142 | take_if_free: who was woken still comes first the next time | comparison | `one-queue-1-4` |

## Scheduler

| | Mistake | Noticed by | First case, or why nobody noticed |
|---|---|---|---|
| 45 | claim: a read and a write | all orders | `orders/one queue, waits for the end, gives the number back` |
| 46 | claim_at_the_end: the number stays noted | comparison | `one-queue-1-4` |
| 47 | start: the wakeups of the last task stay | comparison | `one-queue-1-4` |
| 48 | give_back: who waits for the number is forgotten | comparison | `one-queue-1-4` |
| 49 | set_free: is not handed over | comparison | `one-queue-1-4` |
| 50 | set_free: wakes first | all orders | `orders/one queue, waits for the end` |
| 51 | next: does not ask whether a wakeup has come | comparison | `one-queue-1-4` |
| 52 | next: the turn does not begin | comparison | `one-queue-1-4` |
| 53 | next: the time is not noted | comparison | `one-queue-1-4` |
| 54 | uses_wakeup: a read and a write | all orders | `orders/one queue, waits for the end` |
| 55 | uses_wakeup: all that have come | comparison | `one-queue-1-4` |
| 56 | left: the task has to be left again | comparison | `one-queue-1-4` |
| 57 | left: the calls are made again | comparison | `taking-half-8-6` |
| 58 | left: what was kept is not called | comparison | `passed-over-3-10` |
| 59 | left: a wakeup that has come is not used | comparison | `one-queue-2-3` |
| 60 | left: somebody stays on the stack | comparison | does not end |
| 61 | left: the number of a task that ended stays used | comparison | `passed-over-1-4` |
| 62 | left: the number is free before the stack is left | comparison | `one-queue-1-4` |
| 63 | wake: one that is not asleep | comparison | `one-queue-1-4` |
| 64 | wake, to halted: does not call it | comparison | `evening-out-to-halted-2-3` |
| 65 | wake, to halted: calls a second one | comparison | `taking-to-halted-3-10` |
| 66 | wake, to halted: takes the note before the task is there | all orders | `taking-to-halted/3 CPUs, each keeps its CPU` |
| 67 | wake, to halted: does not ask who has halted | comparison | `taking-to-halted-2-3` |
| 68 | about_to_halt: the note stays if there is something | comparison | `taking-2-3` |
| 69 | about_to_halt: looks only at its own queue | comparison | `taking-2-3` |
| 70 | about_to_halt: notes nothing if its timer wakes a task | comparison | `one-queue-1-4` |
| 71 | only_waits: does not ask for timers | comparison | `one-queue-1-4` |
| 72 | due: not for tasks that sleep until a time | comparison | `one-queue-1-4` |
| 73 | due: not for comparing, if the CPU has halted | comparison | `evening-out-1-4` |
| 74 | timer: wakes one task at most | comparison | `one-queue-1-4` |
| 75 | timer: one step too late | comparison | `one-queue-1-4` |
| 76 | timer: the task is still noted | comparison | `one-queue-1-4` |
| 77 | sleeps_until: does not see that it is in a list | all orders, without an end | `wrong/` needs more memory than there is |
| 78 | next: does not see that the task that ends is in a list of times | all orders | `wrong/until a time, woken by somebody else, ends` |
| 79 | next: does not see that the task that ends is noted as waiting | all orders | `wrong/ends in a list` |
| 80 | sleeps_until: in front of those with the same time | comparison | `one-queue-1-4` |
| 81 | take: still noted as halted, words | comparison | `taking-2-3` |
| 82 | take: still noted as halted, own queue | comparison | `one-queue-2-3` |
| 83 | take: still noted as halted, when comparing | comparison | `evening-out-2-3` |
| 84 | take: still noted as halted, if the queue is empty | comparison | `fixed-2-3` |
| 85 | take: compares each time | comparison | `evening-out-1-4` |
| 86 | take: the time between is always the same | chance | `all_distances_come_equally_often` |
| 87 | draw: all CPUs begin with the same | chance | `no_two_rows_are_the_same` |
| 88 | turns_between: never the longest | chance | `all_distances_come_equally_often` |
| 89 | take: from others although it has something | comparison | `taking-2-3` |
| 90 | take_own: the length stays | comparison | `fixed-1-4` |
| 91 | take_other: asks only one | comparison | `taking-newest-3-10` |
| 92 | take_other: half rounded down | comparison | `taking-half-2-3` |
| 93 | take_other: the rest stays in the hands | comparison | `taking-half-2-3` |
| 94 | longest: the last one of equally long ones | comparison | `taking-3-10` |
| 95 | longest: all begin at the first CPU | comparison | `taking-3-10` |
| 96 | even_out: all of the difference | comparison | `evening-out-2-3` |
| 97 | even_out: half rounded up | comparison | `evening-out-2-3` |
| 98 | even_out: only from one more | comparison | `evening-out-2-3` |
| 99 | even_out: does not count that it runs nothing | comparison | `evening-out-2-3` |
| 100 | even_out: counts a task that sleeps or ends | comparison | `evening-out-2-3` |
| 101 | even_out: nothing is marked | comparison | `evening-out-2-3` |
| 102 | even_out: takes marked ones although it has something | comparison | `evening-out-2-3` |
| 103 | even_out: leaves marked ones although it has nothing | comparison | `evening-out-2-3` |
| 104 | next: the mark stays | comparison | `evening-out-2-3` |
| 105 | take_into_hands: the length stays | comparison | `taking-2-3` |
| 106 | take_into_hands: the newest in the wrong order | comparison | `taking-half-of-newest-2-3` |
| 107 | take_into_hands: counts before it has the lock | **nobody** | no effect: the number can be a moment old, and it takes no more than there are |
| 108 | put_down: the first one is counted too | comparison | `evening-out-2-3` |
| 109 | put_down: calls nobody | comparison | `taking-half-8-6` |
| 110 | put_down: calls one too many | comparison | `taking-half-8-6` |
| 111 | put_down: calls one CPU for all | place | `all_who_have_halted_while_tasks_were_on_the_way_are_called` |
| 112 | put, one queue: calls nobody | comparison | `one-queue-2-3` |
| 113 | put: asks who has halted before the task is there | all orders | `both/2 CPUs, no CPU to spare` |
| 114 | put: calls one that cannot take it | comparison | `evening-out-to-halted-2-3` |
| 115 | insert: the note stays | comparison | `fixed-2-3` |
| 116 | insert: calls nobody | comparison | `fixed-2-3` |
| 117 | call_from: the note stays | comparison | `one-queue-2-3` |
| 118 | call_from: the note about the timer stays | comparison | `one-queue-1-4` |
| 119 | call_from: does not prefer itself | comparison | `one-queue-2-3` |
| 120 | note_awake, one word: does nothing | comparison | `taking-one-word-1-4` |
| 121 | claim_one: a read and a write | claims | `no_cpu_is_called_twice_and_none_is_forgotten` |
| 122 | claim_one, one word: takes all notes away | comparison | `taking-one-word-2-3` |
| 123 | claim_one, one word: gives up if somebody else changes it | all orders | `taking-one-word/2 CPUs, 2 give up` |
| 124 | change: passes over the task that it has to leave itself | comparison | `passed-over-1-4` |
| 125 | change: waits for nobody, passed over | all orders | `passed-over/2 CPUs, 2 give up` |
| 126 | change: nobody is on the stack | all orders | `waited-for/2 CPUs, 2 give up` |
| 127 | change: nobody is called | comparison | `passed-over-3-10` |
| 128 | change: calls although no task was put in | comparison | `passed-over-2-3` |
| 129 | change: the lock is given back before the task is left | all orders | `lock-held/2 CPUs, 2 give up` |
| 133 | draw: always the same number | chance | `all_distances_come_equally_often` |
| 134 | draw: the same after each start of the machine | chance | `no_two_rows_are_the_same` |
| 137 | left: the task is not marked any more before it is put back | place | `a_task_is_found_while_left_waits` |
| 138 | place: looks first who leaves the task | place | `a_task_is_found_where_it_runs_before_left_is_done` |
