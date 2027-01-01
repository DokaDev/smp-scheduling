# Plan

## Parts

- **Library**: the queues of ready tasks, the states of a task, and what tasks wait with: a list of those who wait, a lock that lets them sleep, a count that remembers wakeups, the end of another task. It knows nothing of registers, stacks and interrupts. It says which task runs next and which CPU has to be called, and is told what has happened. Its locks and its access to memory are those of [smp-locks](https://github.com/DokaDev/smp-locks), as a submodule.
- **Explorer**: that of smp-locks, an ordinary program that runs the library through all orders of steps, with two kinds of memory.
- **Simulation**: an ordinary program with a clock of its own. Which task runs where and when, for many tasks and long times, compared with the best that is possible.
- **Kernel**: the loader and the machine of [uefi-elf-loader](https://github.com/DokaDev/uefi-elf-loader) as a submodule. It wakes the CPUs as in smp-locks, and switches as in [context-switching](https://github.com/DokaDev/context-switching): by a call, and from the interrupt of the timer.

## Ways to share the tasks

| Way | Ready tasks | Who moves them |
|---|---|---|
| one queue | all in one, behind one lock | nobody, each CPU takes the next one |
| fixed | a queue for each CPU | nobody |
| taking | a queue for each CPU | a CPU that has nothing left takes from another one |
| evening out | a queue for each CPU | each CPU compares from time to time |
| both | a queue for each CPU | the last two together |

With taking: one task or half of them, the one that has waited longest or the one that came last, from the longest queue or from the next one that has any. All [kernels that were read](existing-kernels.md) take one task, none takes half.

Evening out: with and without the rule that a task that was moved is not moved again before it has run, unless the other CPU has nothing else. Without it the simulation has a task that goes from queue to queue and never runs, with 5 tasks on 2 CPUs that compare after every turn. With it no task got nothing, for 1 to 8 turns between two looks and five numbers of tasks and CPUs. So the rule is on unless a try says otherwise. With taking it is not needed: the CPU runs the oldest one that it has taken at once.

The time between two looks is fixed, or has a part by chance, as in [one of the kernels](existing-kernels.md). With a fixed one it can be the same task each time that gets less.

The queues are behind locks. The list with two ends [without a lock](papers.md#taking-work-from-another-cpu) is left out: its owner goes on with what came last, here the one that has waited longest runs next.

Where a woken task goes: where it ran last, to the CPU that wakes it, or to one that has nothing to do and only otherwise where it ran last.

Within a queue the next one is always the one that has waited longest, and all turns are equally long.

## What has to hold at any time

- A task is in exactly one place: running on one CPU, in one queue, in one list of those who wait, or ended.
- A stack is used by one CPU at a time.
- No CPU stays halted while a task is ready that it could run, except with the way "fixed", and with evening out alone until the CPU compares the next time.
- A wakeup that had to wake a task has done so once.
- Who waits for a lock that is handed over gets it if everybody who has it gives it back. If it is left free for anybody, a woken task can come too late any number of times.
- A task that sleeps until a time is woken by nobody else meanwhile. Who breaks that gets a report.

## What is tried

| Try | Expected |
|---|---|
| tasks with known values in all registers are moved between CPUs all the time | unchanged |
| a task is woken while the CPU it ran on still saves its registers, nothing prevents it | two CPUs on one stack |
| the same, but the CPU says when it has left the stack, and the next one waits for that | right |
| the same, but a task that is not saved yet goes back to the CPU it ran on | right |
| a task looks, finds nothing, then notes that it sleeps | a wakeup in between is lost, the task sleeps for good |
| it notes first and looks again, or both are behind one lock, or the wakeup is counted | not lost |
| a CPU finds its queue empty, then notes that it has nothing to do, then halts | work that is put there in between lies until the next interrupt |
| it notes first and looks again, with interrupts off until it halts | does not lie there |
| a message is sent only to a CPU that has noted that it has nothing to do | none is missing |
| two CPUs take from each other at the same moment | nobody waits for good, each task is there once |
| one task, and seven CPUs that have nothing to do | it runs, and is not carried around. With evening out it can be: a CPU sees how long the queue of another one is, not whether that one runs something |
| all tasks begin on one CPU | fixed: the others have nothing to do. Otherwise all CPUs have work after one turn at the latest, with evening out alone after the time between two looks |
| 3 tasks on 2 CPUs that never give up | fixed and taking: one gets twice as much as the other two. One queue: equal to within a turn |
| a task ends while another one waits for its end | the stack is used again only after the CPU has left it |
| a lock that lets sleep, 2 to 32 tasks on 1 to 8 CPUs | no addition lost, all tasks end |
| the same, handed to the next one, or free for anybody | anybody: more turns, some wait long. Handed over: in order, and every turn costs a wakeup |
| the same, free, but handed to a task that was woken once and did not get it | nobody waits for good. With one queue nearly as many turns as free, with own queues and short work perhaps far fewer |
| wait in a loop for a while, then sleep. The holder is not running | the loop ends at once if the one who waits can see that |
| two tasks wait for each other | noticed: nobody is ready, and no wakeup can come any more |

What is expected to go wrong has to go wrong at least once. What damages a stack is tried without KVM only.

## Checks

- The library in the explorer: small cases with 2 and 3 CPUs, all orders. Each order of memory in it is made weaker by one step, one at a time.
- The rules above after each step of long random sequences, against a second, slow version written from the rules.
- In the kernel, from time to time and from outside: no CPU is halted while a task is ready that it could run. For a moment that is allowed, so it counts only if it stays.
- Every run of the kernel with KVM and without it, with 1, 2, 3, 4 and 8 CPUs. Each has a limit in time, and what does not end is named, unless all CPUs hang with interrupts off.
- Mistakes are put in on purpose, one at a time, to see who notices.

## Measurements

KVM, with nothing else running, 10 boots in two series. In each boot first what shows that the measurement is right: an empty one, a known length of work, one task alone, the same way under two names, and gaps in which a CPU was taken away.

| What | How |
|---|---|
| a task gives up | with 1, 2, 4 and 8 CPUs, one queue and own queues |
| when the one queue becomes the limit | work of 0.5 µs to 1 ms between two turns, one queue against own queues with taking, 2, 4 and 8 CPUs. Next to what was [calculated](papers.md#one-queue-or-one-for-each-cpu): an access longer than 1/15 of the work with 8 CPUs, earlier with turns. That holds for work by chance. If it is always the same the CPUs line up, and nobody waits until the access is longer than 1/7 of it. So both |
| a task wakes another one | from the call until the other one runs: on the same CPU, on one that has halted for 50 µs and for 5 ms, on one that looks in a loop, on one that is busy |
| a message to another CPU | what the sender pays, and when it arrives |
| work that comes unevenly | many tasks of different length, started on one CPU. Time until all are done, against the best possible, for each way |
| shares | 3 tasks on 2 CPUs, 9 on 8, after 0.1 and 1 s. Evening out every 4 turns, every 5, and after 2 to 6 by chance. In the simulation the last one is the most equal with every number of tasks, but there it costs nothing to move a task |
| a task moves to another CPU | time for its next pass over 4 KiB to 4 MiB |
| loop or sleep | work behind the lock from 0.1 µs to 1 ms, 2 to 32 tasks, one queue and own queues. Sleep at once, only loop, loop for as long as half a switch and then sleep, only one of those who wait loops and the others sleep. Given back in the three ways above. Outside the lock nothing, or 4 times the work behind it. Turns in a second, wakeups for each turn, and the CPU time that the waiting takes |
| fewer real CPUs than the machine has | the rows about waking, loop or sleep, and uneven work, and the same with as many real ones |

Messages between CPUs are sent in fixed numbers. CPUs that have nothing to do halt, except where looking in a loop is what is measured.
