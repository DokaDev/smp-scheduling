#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Puts single mistakes into copies of src/ and sees who notices.

Runs in the container: ./dev tests/mistakes.py [part of a name | n/m | numbers with commas between]
n/m is the n-th of m parts, which can run next to each other.
Weaker orders are not among them, the explorer tries those by itself (weaker/).
A line of the result: time (UTC), number, file, mistake, who noticed, and the first case.
- "the compiler": it does not build, with the first error
- "rules": the comparison with the slow version written from the rules, one step after the other
- "place": what others find while a CPU is about to take a lock
- "chance": how many turns lie between two times at which a CPU compares the queues
- "claims": two CPUs wake at the same time, and two have halted
- "x86": the explorer, all orders of steps. Asked only if none of these notices, because it takes longest.
  It stops at the first part that notices. What takes long is not run.
- "only the language": the explorer, but not with the memory of x86
- "the explorer without an end": one of the two, it has used up the memory of the container
Mistakes that change nothing a caller could see have the reason with them.
Fails if another one is not noticed, or if one of these is. Stops if a build or a test ends in a way that no
mistake in the source explains, and if the disk is nearly full.
"""
import collections
import json
import os
import re
import resource
import shutil
import signal
import subprocess
import sys
import tempfile
import time

# In MiB. On a full disk a build fails, and that says nothing about the mistake.
ROOM = 5000
# In seconds of processor time, so it does not matter how much else is running. Who uses it up does not end:
# without a mistake nothing may take more than a third of it, which is looked at first.
LIMIT = 90
# What each program took.
TOOK = []

# Building takes most of the time. The comparison is as fast with level 1, the explorer is not.
QUICK_BUILD = {
    "rules": {"CARGO_PROFILE_DEV_DEBUG": "0", "CARGO_PROFILE_DEV_OPT_LEVEL": "1"},
    "place": {"CARGO_PROFILE_DEV_DEBUG": "0", "CARGO_PROFILE_DEV_OPT_LEVEL": "1"},
    "chance": {"CARGO_PROFILE_DEV_DEBUG": "0", "CARGO_PROFILE_DEV_OPT_LEVEL": "1"},
    "claims": {"CARGO_PROFILE_DEV_DEBUG": "0", "CARGO_PROFILE_DEV_OPT_LEVEL": "1"},
    "explorer": {"CARGO_PROFILE_DEV_DEBUG": "0"},
}

# The quick ones first.
PARTS = ["fixed/", "waiters/", "both/", "lock-held/", "waited-for/", "evening-out-to-halted/", "passed-over/",
         "taking-to-halted/", "evening-out/", "taking-where-woken/", "taking-one-word/", "orders/", "one-queue/",
         "sleeping/", "taking/", "wrong/"]
# Files that are used by a few parts only.
CASES = {
    "waiters": ["waiters/", "orders/", "sleeping/", "wrong/"],
    "sleeping": ["sleeping/", "wrong/"],
}

# (file, name, text as it is, text with the mistake). The text has to be there exactly once.
# A fifth entry says why the change has no effect.
MISTAKES = [
    ("list", "append: the one before does not know the new one", "links(last - 1).behind.write(task + 1);", ""),
    ("list", "append: the new one does not know the one before", "links(task).before.write(last);", ""),
    ("list", "prepend: into an empty list, the end is not noted",
     "if self.is_empty() {\n                self.last.write(task + 1);", "if self.is_empty() {"),
    ("list", "prepend: the one behind does not know the new one", "links(first - 1).before.write(task + 1);", "",
     "only the lock that hands over after one wakeup in vain puts a task at the front, and as long as one stands "
     "there the lock is held until that one gets it, so nobody behind it takes itself out"),
    ("list", "take_first: follows the old link of the only one",
     "let behind = if self.last.read() == first + 1 {\n                NOBODY\n            } else {\n                links(first).behind.read()\n            };",
     "let behind = links(first).behind.read();"),
    ("list", "take_last: the only one stays the first", "self.first.write(NOBODY);", ""),
    ("list", "take_out: the one behind keeps the old link", "links(behind - 1).before.write(before);", ""),
    ("list", "take_out: the one before keeps the old link", "links(before - 1).behind.write(behind);", ""),
    ("list", "take_out: does not see that it is the last", "} else if self.last.read() == task + 1 {", "} else if false {"),
    ("list", "take_if: does not look at the last one", "while !wanted(at) {\n                if at == last {",
     "while at == last || !wanted(at) {\n                if at == last {"),

    ("waiters", "enter_unless: into the list a second time", "if waits && noted < WAITS {", "if waits {"),
    ("waiters", "enter_unless: who comes again waits behind all others", "tasks.prepend(links, task);", "tasks.append(links, task);"),
    ("waiters", "enter_unless: who comes again is like a new one", "here.note(task, noted + WAITS);", "here.note(task, WAITS);"),
    ("waiters", "enter_unless: stays in the list when it need not wait",
     "if noted >= WAITS {\n                        tasks.take_out(links, task);\n                    }", ""),
    ("waiters", "enter_unless: looks before it has the lock",
     "self.locked(here.cpu(), |tasks| {\n            let waits = !there();", "let waits = !there();\n        self.locked(here.cpu(), |tasks| {"),
    ("waiters", "leave: always says that it was there", "            noted\n        })", "            let _ = noted;\n            true\n        })"),
    ("waiters", "leave: stays in the list", "if noted {\n                tasks.take_out(|task| here.waits(task), task);", "if noted {"),
    ("waiters", "wake_first: the one that came last", "let first = tasks.take_first(", "let first = tasks.take_last("),
    ("waiters", "wake_first: the task is still noted", "here.note(task, NOTHING);\n            }\n            tell(first, again);", "}\n            tell(first, again);"),
    ("waiters", "wake_first: everybody was woken before", "again = here.noted(task) == WAITS_AGAIN;", "again = true;"),
    ("waiters", "wake_first: tells after the lock",
     """        self.locked(here.cpu(), |tasks| unsafe {
            let first = tasks.take_first(|task| here.waits(task));
            let mut again = false;
            if let Some(task) = first {
                again = here.noted(task) == WAITS_AGAIN;
                here.note(task, NOTHING);
            }
            tell(first, again);
            first
        })""",
     """        let (first, again) = self.locked(here.cpu(), |tasks| unsafe {
            let first = tasks.take_first(|task| here.waits(task));
            let mut again = false;
            if let Some(task) = first {
                again = here.noted(task) == WAITS_AGAIN;
                here.note(task, NOTHING);
            }
            (first, again)
        });
        tell(first, again);
        first"""),
    ("waiters", "wake_all: only one", "Some(task) => calls = calls.and(here.wake(task)),", "Some(task) => return here.wake(task),"),
    ("waiters", "wake_all: until nobody waits", "for _ in 0..TASKS {", "loop {",
     "ends later, or not at all if tasks come back faster than they are woken, which no program here does"),

    ("sleeping", "take: always the long way", "self.try_take(here) || {", "{"),
    ("sleeping", "try_take: does not read first", "self.holder.load(Relaxed) == 0\n            && self", "self",
     "only slower, a locked instruction although somebody has it"),
    ("sleeping", "try_take: a read and a write",
     "&& self\n                .holder\n                .compare_exchange(0, number(here), Acquire, Relaxed)\n                .is_ok()",
     "&& {\n                self.holder.store(number(here), Relaxed);\n                true\n            }"),
    ("sleeping", "handed over: does not look whether somebody waits",
     "match self.holder.compare_exchange(me, 0, Release, Relaxed) {\n                Ok(_) => return Calls::NOBODY,\n                Err(old) => had_it(old, me),\n            }",
     "if self.holder.swap(0, Release) & !SOMEBODY_WAITS == me {\n                return Calls::NOBODY;\n            }"),
    ("sleeping", "handed over: without the note that others wait", "((task + 1) * 2) | SOMEBODY_WAITS", "(task + 1) * 2"),
    ("sleeping", "handed over: nobody gets it", "((task + 1) * 2) | SOMEBODY_WAITS", "{\n                            let _ = task;\n                            SOMEBODY_WAITS\n                        }"),
    ("sleeping", "after one: is never handed over", "if again || HANDED == handed::ALWAYS", "if HANDED == handed::ALWAYS"),
    ("sleeping", "after one: who was woken is not noted", "self.waiters.comes_first(here, task);", ""),
    ("sleeping", "after one: the others in the list are forgotten",
     "self.waiters.comes_first(here, task);\n                        SOMEBODY_WAITS", "self.waiters.comes_first(here, task);\n                        0"),
    ("sleeping", "after one: who got it still comes first the next time", "// woken.\n            self.waiters.forget(here);", "// woken."),
    ("sleeping", "free: the note is lost when it is given back", "self.holder.fetch_add(me.wrapping_neg(), Release)", "self.holder.swap(0, Release)"),
    ("sleeping", "free: the note goes with the first one", "if first.is_none() && self", "if self"),
    ("sleeping", "free: the note is never taken away", "if first.is_none() && self", "if false && self",
     "only slower, from then on everybody takes the long way"),
    ("sleeping", "free: the next holder goes with the note",
     "self.holder\n                    .fetch_add(SOMEBODY_WAITS.wrapping_neg(), Relaxed);", "self.holder.store(0, Relaxed);"),
    ("sleeping", "take: does not see that it was handed over", "if holder == me {\n                return true;\n            }", ""),
    ("sleeping", "take: whoever takes it takes the note away", "let new = old | if holder == 0 { me } else { SOMEBODY_WAITS };",
     "let new = if holder == 0 { me } else { old | SOMEBODY_WAITS };"),
    ("sleeping", "take: sleeps without a note in the lock", "if holder != 0 && old & SOMEBODY_WAITS != 0 {", "if holder != 0 {"),
    ("sleeping", "take: sleeps if somebody changes it meanwhile", "Err(newer) => old = newer,", "Err(newer) => {\n                    old = newer;\n                    let _ = old;\n                    return false;\n                }"),
    ("sleeping", "count, take: takes what is not there", "if there > 0 {\n                self.there.write(there - 1);\n            }", "self.there.write(there.wrapping_sub(1));"),
    ("sleeping", "count, take: does not count", "if there > 0 {\n                self.there.write(there - 1);\n            }", ""),
    ("sleeping", "count, give: one at most", "self.there.write(self.there.read() + 1);", "self.there.write(1);"),

    ("scheduler", "claim: a read and a write",
     "self.all.tasks[task]\n            .used\n            .compare_exchange(FREE, USED, Acquire, Relaxed)\n            .is_ok()",
     "let used = &self.all.tasks[task].used;\n        used.load(Acquire) == FREE && {\n            used.store(USED, Relaxed);\n            true\n        }"),
    ("scheduler", "claim_at_the_end: the number stays noted", "_ if old == me | HANDED_OVER => USED,", "_ if old == me | HANDED_OVER => return true,"),
    ("scheduler", "start: the wakeups of the last task stay", "self.all.tasks[task].wakeups.store(0, Relaxed);", ""),
    ("scheduler", "give_back: who waits for the number is forgotten", "self.set_free(task)\n    }\n\n    /// A task with a claimed number",
     "self.all.tasks[task].used.store(FREE, Release);\n        Calls::NOBODY\n    }\n\n    /// A task with a claimed number"),
    ("scheduler", "set_free: is not handed over", "used.store(waits | HANDED_OVER, Release);", ""),
    ("scheduler", "set_free: wakes first",
     "used.store(waits | HANDED_OVER, Release);\n        self.wake((waits - AWAITED) / 2)",
     "let calls = self.wake((waits - AWAITED) / 2);\n        used.store(waits | HANDED_OVER, Release);\n        calls"),
    ("scheduler", "next: does not ask whether a wakeup has come", "if self.uses_wakeup(task) {\n                return Next::Same;\n            }", ""),
    ("scheduler", "next: the turn does not begin", "me.began.write(now);", ""),
    ("scheduler", "next: the time is not noted", "self.sleeps_until(task, until);", "let _ = until;"),
    ("scheduler", "uses_wakeup: a read and a write",
     "wakeups.load(Relaxed) != 0 && wakeups.fetch_add(ASLEEP, Acquire) != 0",
     "{\n            let there = wakeups.load(Acquire);\n            if there != 0 {\n                wakeups.store(there - 1, Relaxed);\n            }\n            there != 0\n        }"),
    ("scheduler", "uses_wakeup: all that have come", "wakeups.fetch_add(ASLEEP, Acquire) != 0", "wakeups.swap(0, Acquire) != 0"),
    ("scheduler", "left: the task has to be left again", "unsafe { me.leaves.write(0) };", ""),
    ("scheduler", "left: the calls are made again", "me.calls.write(0);", ""),
    ("scheduler", "left: what was kept is not called", "        kept.and(calls)\n", "        calls\n"),
    ("scheduler", "left: a wakeup that has come is not used", "PUT_TO_SLEEP if self.falls_asleep(task) => Calls::NOBODY",
     "PUT_TO_SLEEP => {\n                    self.falls_asleep(task);\n                    Calls::NOBODY\n                }"),
    ("scheduler", "left: somebody stays on the stack", "self.all.tasks[task].entered.store(0, Release);", ""),
    ("scheduler", "left: the number of a task that ended stays used", "                self.set_free(task)\n            } else {", "                Calls::NOBODY\n            } else {"),
    ("scheduler", "left: the number is free before the stack is left",
     "if let (Saved::NotLookedAt, Why::Ends, Some(task)) = (W::SAVED, why, old) {", "if let (Why::Ends, Some(task)) = (why, old) {"),
    ("scheduler", "wake: one that is not asleep", ".fetch_add(1, AcqRel) != ASLEEP {", ".fetch_add(1, AcqRel) == ASLEEP - 1 {"),
    ("scheduler", "wake, to halted: does not call it", "self.insert(task, cpu);\n                return self.message(cpu);", "self.insert(task, cpu);\n                return Calls::NOBODY;"),
    ("scheduler", "wake, to halted: calls a second one",
     "return self.put(task, all.find(|cpu| self.has_halted(*cpu)).unwrap_or(last));",
     "let calls = self.put(task, all.find(|cpu| self.has_halted(*cpu)).unwrap_or(last));\n                return calls.and(self.call_halted());"),
    ("scheduler", "wake, to halted: takes the note before the task is there", "if W::TAKES.is_some() {\n                // Only looks.", "if false {\n                // Only looks."),
    ("scheduler", "wake, to halted: does not ask who has halted", "all.find(|cpu| self.has_halted(*cpu)).unwrap_or(last)", "all.find(|_| true).unwrap_or(last)"),
    ("scheduler", "about_to_halt: the note stays if there is something", "if !empty {\n                    self.note_awake();\n                }", ""),
    ("scheduler", "about_to_halt: looks only at its own queue", "(0..CPUS).all(empty)", "empty(self.cpu)"),
    ("scheduler", "about_to_halt: notes nothing if its timer wakes a task", "Self::ONE && self.me().sleepers.read() != NOBODY", "false"),
    ("scheduler", "only_waits: does not ask for timers", "halted < TIMED && halted.count_ones()", "(halted % TIMED).count_ones()"),
    ("scheduler", "due: not for tasks that sleep until a time", "[compares, wakes]", "[compares, wakes.filter(|_| false)]"),
    ("scheduler", "due: not for comparing, if the CPU has halted", "} else if W::TAKES.is_none() {\n            self.evens_at()", "} else if false {\n            self.evens_at()"),
    ("scheduler", "timer: wakes one task at most", "calls = calls.and(self.wake(task));\n        }", "calls = calls.and(self.wake(task));\n            break;\n        }"),
    ("scheduler", "timer: one step too late", "task.until.read() > now", "task.until.read() >= now"),
    ("scheduler", "timer: the task is still noted", "task.timed.store(0, Release);", ""),
    ("scheduler", "sleeps_until: does not see that it is in a list", "self.is_in_no_list_of_times(task, Acquire);", ""),
    ("scheduler", "next: does not see that the task that ends is in a list of times", "            self.is_in_no_list_of_times(task, Relaxed);\n", ""),
    ("scheduler", "next: does not see that the task that ends is noted as waiting", "            waits_for_nothing(task, unsafe { self.noted(task) });\n", ""),
    ("scheduler", "sleeps_until: in front of those with the same time", "other.until.read() <= until", "other.until.read() < until"),
    ("scheduler", "take: still noted as halted, words", "if matches!(why, Why::Idle) && Self::IN_WORDS {\n            self.note_awake();\n        }", ""),
    ("scheduler", "take: still noted as halted, own queue",
     "if !Self::IN_WORDS {\n                    self.awake_in(queue);\n                }\n                let task", "let task"),
    ("scheduler", "take: still noted as halted, when comparing",
     "if !Self::IN_WORDS {\n                    self.awake_in(queue);\n                }\n                while let", "while let"),
    ("scheduler", "take: still noted as halted, if the queue is empty", "(Self::IN_WORDS || !was_idle) && queue", "queue"),
    ("scheduler", "take: compares each time", "unsafe { self.me().evened.write(now) };", ""),
    ("scheduler", "take: the time between is always the same", "self.draw(now);", ""),
    ("scheduler", "draw: all CPUs begin with the same", "(self.cpu + 1).wrapping_mul(MIXES)", "MIXES"),
    ("scheduler", "turns_between: never the longest", "(2 * evens.around + 1)", "(2 * evens.around)"),
    ("scheduler", "take: from others although it has something", "if own.is_none() && !matches!(why, Why::GivesUp) =>", "if own.is_none() =>"),
    ("scheduler", "take_own: the length stays", "self.shorter(queue, 1);", ""),
    ("scheduler", "take_other: asks only one", "for step in 1..CPUS {\n            let from", "for step in 1..2 {\n            let from"),
    ("scheduler", "take_other: half rounded down", "length.div_ceil(2)", "(length / 2).max(1)"),
    ("scheduler", "take_other: the rest stays in the hands", "if matches!(takes.many, Many::Half) {\n                self.put_down(false);\n            }", ""),
    ("scheduler", "longest: the last one of equally long ones", "if other.0 > longest.0 {", "if other.0 >= longest.0 {"),
    ("scheduler", "longest: all begin at the first CPU", "map(|step| (self.cpu + step) % CPUS);", "map(|step| if step <= self.cpu { step - 1 } else { step });"),
    ("scheduler", "even_out: all of the difference", "(more / 2).max(1).min(length)", "more.min(length)"),
    ("scheduler", "even_out: half rounded up", "(more / 2).max(1).min(length)", "more.div_ceil(2).min(length)"),
    ("scheduler", "even_out: only from one more", "if more >= evens.from {", "if more > evens.from {"),
    ("scheduler", "even_out: does not count that it runs nothing", "(length + usize::from(!matches!(why, Why::GivesUp)))", "length"),
    ("scheduler", "even_out: counts a task that sleeps or ends", "(length + usize::from(!matches!(why, Why::GivesUp)))", "(length + usize::from(matches!(why, Why::Idle)))"),
    ("scheduler", "even_out: nothing is marked", "last(task).write(last(task).read() | MOVED);", ""),
    ("scheduler", "even_out: takes marked ones although it has something", "own == 0 && !matches!(why, Why::GivesUp)", "own == 0"),
    ("scheduler", "even_out: leaves marked ones although it has nothing", "evens.again || has_nothing", "evens.again"),
    ("scheduler", "next: the mark stays", "self.all.tasks[task].last.write(self.cpu);", "self.all.tasks[task].last.write(self.cpu | (self.all.tasks[task].last.read() & MOVED));"),
    ("scheduler", "take_into_hands: the length stays", "self.shorter(queue, taken);", ""),
    ("scheduler", "take_into_hands: the newest in the wrong order", "hands.prepend(links, task)", "hands.append(links, task)"),
    ("scheduler", "take_into_hands: counts before it has the lock",
     "let taken = self.locked(&self.all.queues[from], |queue| {\n            let many = many(queue.length.load(Relaxed));",
     "let many = many(self.all.queues[from].length.load(Relaxed));\n        let taken = self.locked(&self.all.queues[from], |queue| {",
     "the number can be a moment old, and it takes no more than there are"),
    ("scheduler", "put_down: the first one is counted too", "count -= usize::from(first.is_some());", ""),
    ("scheduler", "put_down: calls nobody", "for _ in 0..count {\n            calls = calls.and(self.call_halted());\n        }", ""),
    ("scheduler", "put_down: calls one too many", "for _ in 0..count {", "for _ in 0..=count {"),
    ("scheduler", "put_down: calls one CPU for all", "for _ in 0..count {", "for _ in 0..count.min(1) {"),
    ("scheduler", "put, one queue: calls nobody", "self.call_from(queue, self.all.tasks[task].last.read())", "Calls::NOBODY"),
    ("scheduler", "put: asks who has halted before the task is there",
     "if self.insert(task, on) {\n            return self.message(on);\n        }",
     "if W::TAKES.is_some() {\n            let halted = self.claim_halted([on, self.cpu], |_| true);\n            self.insert(task, on);\n            return halted.map_or(Calls::NOBODY, |cpu| self.message(cpu));\n        }\n        if self.insert(task, on) {\n            return self.message(on);\n        }"),
    ("scheduler", "put: calls one that cannot take it", "self.claim_halted([on, on], |cpu| cpu == on)", "self.claim_halted([on, on], |_| true)"),
    ("scheduler", "insert: the note stays", "queue.halted.write(0);", ""),
    ("scheduler", "insert: calls nobody", "                halted\n            }\n        })", "                let _ = halted;\n                false\n            }\n        })"),
    ("scheduler", "call_from: the note stays", "queue.halted.write(halted & !((1 + TIMED) << cpu));", ""),
    ("scheduler", "call_from: the note about the timer stays", "!((1 + TIMED) << cpu)", "!(1 << cpu)"),
    ("scheduler", "call_from: does not prefer itself", "let cpu = [self.cpu, last]", "let cpu = [last, last]"),
    ("scheduler", "note_awake, one word: does nothing", "self.claim_one(self.cpu);", ""),
    ("scheduler", "claim_one: a read and a write", "halted.load(Relaxed) != 0 && halted.compare_exchange(1, 0, Relaxed, Relaxed).is_ok()",
     "halted.load(Relaxed) != 0 && {\n                    halted.store(0, Relaxed);\n                    true\n                }"),
    ("scheduler", "claim_one, one word: takes all notes away", "old & !(1 << cpu)", "0"),
    ("scheduler", "claim_one, one word: gives up if somebody else changes it", "Err(newer) => old = newer,\n                    }\n                }\n                false",
     "Err(newer) => {\n                            old = newer;\n                            let _ = old;\n                            return false;\n                        }\n                    }\n                }\n                false"),
    ("scheduler", "change: passes over the task that it has to leave itself", "Some(task) == old || self", "self"),
    ("scheduler", "change: waits for nobody, passed over", "Saved::PassedOver => old.is_none(),", "Saved::PassedOver => false,"),
    ("scheduler", "change: nobody is on the stack", "if !matches!(W::SAVED, Saved::LockHeld) {\n                entered.store(1, Relaxed);\n            }", ""),
    ("scheduler", "change: nobody is called", "self.me().calls.write(calls.0);", "let _ = calls;"),
    ("scheduler", "change: calls although no task was put in", "if back.is_some() && next != old {", "if next != old {"),
    ("scheduler", "change: the lock is given back before the task is left", "if !matches!(W::SAVED, Saved::LockHeld) || old.is_none() || next == old {\n            self.unlock(queue);\n        }",
     "self.unlock(queue);\n        if matches!(W::SAVED, Saved::LockHeld) && old.is_some() && next != old {\n            self.lock(queue);\n        }"),
    ("waiters", "ends in a list, and nobody says it",
     "noted < WAITS,\n        \"task {task} ends and", "true,\n        \"task {task} ends and"),
    ("waiters", "ends after it was woken for a lock, and nobody says it", "noted == NOTHING,", "true || noted == NOTHING,"),
    ("waiters", "forget: also what is noted for another list", "here.noted(task) < WAITS,", "true,"),
    ("scheduler", "draw: always the same number",
     "            state ^= state >> 12;\n            state ^= state << 25;\n            state ^= state >> 27;\n", ""),
    ("scheduler", "draw: the same after each start of the machine", "wrapping_mul(MIXES) ^ now,", "wrapping_mul(MIXES),"),
    ("sleeping", "free: anybody can give it back", "        had_it(old, me);\n", ""),
    ("sleeping", "handed over: anybody can give it back", "Err(old) => had_it(old, me),", "Err(_) => {}"),
    ("scheduler", "left: the task is not marked any more before it is put back",
     "            (me.leaves.read(), kept)\n        };", "            let leaves = me.leaves.read();\n            me.leaves.write(0);\n            (leaves, kept)\n        };"),
    ("scheduler", "place: looks first who leaves the task",
     "        if let Some(cpu) = self.cpus.iter().position(runs) {\n            return Place::Runs(cpu);\n        }\n        if let Some(cpu) = self.cpus.iter().position(leaves) {\n            return Place::Leaves(cpu);\n        }",
     "        if let Some(cpu) = self.cpus.iter().position(leaves) {\n            return Place::Leaves(cpu);\n        }\n        if let Some(cpu) = self.cpus.iter().position(runs) {\n            return Place::Runs(cpu);\n        }"),
    # At the end, so that the others keep their numbers.
    ("sleeping", "take_if_free: whoever takes it takes the note away", "old | number(here), Acquire", "number(here), Acquire"),
    ("sleeping", "take_if_free: only if nobody waits", "old & !SOMEBODY_WAITS == 0\n            && self", "old == 0\n            && self"),
    ("sleeping", "take_if_free: writes although somebody was quicker",
     ".compare_exchange(old, old | number(here), Acquire, Relaxed)\n                .is_ok()",
     ".swap(old | number(here), Acquire)\n                == old"),
    ("sleeping", "take_if_free: who was woken still comes first the next time",
     "// It can be one that was woken. Now it does not ask again.\n            self.waiters.forget(here);", ""),
]


def copy(source, folder):
    shutil.copy(os.path.join(source, "Cargo.toml"), folder)
    for part in "src", "tests":
        shutil.copytree(os.path.join(source, part), os.path.join(folder, part))


class Refused(Exception):
    """By the compiler, with the first error."""


def put(folder, sources):
    # All files, also the unchanged ones: the last mistake may have been in another one.
    for name, text in sources.items():
        with open(os.path.join(folder, "src", name + ".rs"), "w") as f:
            f.write(text)


def build(folder, test):
    """The program with this test."""
    command = ["cargo", "test", "--offline", "--no-run", "--test", test, "--message-format=json-render-diagnostics"]
    environment = os.environ | QUICK_BUILD[test] | {"CARGO_TARGET_DIR": os.path.join(folder, "target")}
    done = subprocess.run(command, cwd=folder, env=environment, capture_output=True, text=True)
    if done.returncode != 0:
        if error := re.search(r"^(error.*)\n *--> ", done.stderr, re.M):
            raise Refused(error[1])
        sys.exit("a build ended without an error in the source:\n" + done.stderr[-1500:])
    said = [json.loads(line) for line in done.stdout.splitlines()]
    return next(line["executable"] for line in said if line.get("executable"))


def limited(folder, program, *arguments):
    """What it says, and how it ended."""
    command = ["sh", "-c", f'ulimit -c 0; ulimit -St {LIMIT}; exec "$0" "$@"', program, *arguments]
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    run = subprocess.run(command, cwd=folder, text=True, errors="replace",
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    TOOK.append(after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime)
    return run.stdout, run.returncode


def rules(folder):
    """Who notices and the first sequence that is not the same, or nothing."""
    said, code = limited(folder, build(folder, "rules"))
    if code == -signal.SIGXCPU:
        return "rules", "does not end"
    differ = re.findall(r"^([a-z][\w-]*-\d+-\d+) \d+: ", said, re.M)
    if (code != 0) != bool(differ):
        sys.exit(f"the comparison stopped with {code}: {said[-1500:]}")
    return ("rules", differ[0]) if differ else None


def small(folder):
    """Which of the small tests notices and the first function that fails, or nothing."""
    for test in "place", "chance", "claims":
        said, code = limited(folder, build(folder, test))
        failed = re.findall(r"^test (\S+) \.\.\. FAILED", said, re.M)
        if (code != 0) != bool(failed):
            sys.exit(f"the test of {test} stopped with {code}: {said[-1500:]}")
        if failed:
            return test, sorted(failed)[0]
    return None


def explorer(folder, parts):
    """Who notices and the first case that did not come out as expected, or nothing."""
    program = build(folder, "explorer")
    language = None
    for part in parts:
        said, code = limited(folder, program, part)
        failed = re.findall(r"^(\S.*?), (x86|language)\b.*NOT AS EXPECTED", said, re.M)
        if code == -signal.SIGXCPU:
            raise RuntimeError(f"the explorer is not done with {part} in time")
        if code == -signal.SIGKILL:
            # Without a mistake there was enough.
            return "the explorer without an end", f"{part} needs more memory than there is"
        if (code != 0) != bool(failed):
            sys.exit(f"the explorer stopped with {code}: {said[-1500:]}")
        for case, memory in failed:
            if memory == "x86":
                return "x86", case
            language = language or ("only the language", case)
    return language


def main():
    wanted = sys.argv[1] if len(sys.argv) > 1 else ""
    chosen = list(enumerate(MISTAKES, 1))
    if part := re.fullmatch(r"(\d+)/(\d+)", wanted):
        chosen = chosen[int(part[1]) - 1::int(part[2])]
    elif re.fullmatch(r"[\d,]+", wanted):
        chosen = [(n, m) for n, m in chosen if str(n) in wanted.split(",")]
    else:
        chosen = [(n, m) for n, m in chosen if wanted in m[0] + ": " + m[1]]
    if not chosen:
        sys.exit("no mistake with this text")
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    count = collections.Counter()
    os.makedirs(os.path.join(root, "build"), exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="mistakes-", dir=os.path.join(root, "build")) as folder:
        # The repository may change while this runs.
        copy(root, folder)
        shutil.copy(os.path.join(root, "Cargo.lock"), folder)
        os.mkdir(os.path.join(folder, "smp-locks"))
        copy(os.path.join(root, "smp-locks"), os.path.join(folder, "smp-locks"))
        sources = {}
        for file, *_ in MISTAKES:
            with open(os.path.join(folder, "src", file + ".rs")) as f:
                sources[file] = f.read()
        wrong = [f"{number} {file}: {name}: the text is there {sources[file].count(right)} times"
                 for number, (file, name, right, *_) in enumerate(MISTAKES, 1) if sources[file].count(right) != 1]
        if wrong:
            sys.exit("\n".join(wrong))

        if failed := rules(folder) or small(folder) or explorer(folder, PARTS):
            sys.exit(f"without a mistake: {failed}")
        if max(TOOK) > LIMIT / 3:
            sys.exit(f"without a mistake: {max(TOOK):.0f} s of processor time, the limit of {LIMIT} s is too near")
        print(f"without a mistake: all as expected, each at most {max(TOOK):.0f} of {LIMIT} s", flush=True)
        for number, (file, name, right, wrong, *reason) in chosen:
            free = shutil.disk_usage(folder).free >> 20
            if free < ROOM:
                sys.exit(f"stopped before {number}: only {free} MiB are free on the disk")
            put(folder, sources | {file: sources[file].replace(right, wrong)})
            try:
                failed = rules(folder) or small(folder) or explorer(folder, CASES.get(file, PARTS))
            except Refused as error:
                count["refused by the compiler"] += 1
                says = f"the compiler: {error}"
            except RuntimeError as error:
                count["NOT DECIDED"] += 1
                says = f"NOT DECIDED: {error}"
            else:
                if failed:
                    who, case = failed
                    says = f"{who}: {case}"
                    count["NOTICED ALTHOUGH WITHOUT EFFECT" if reason else f"noticed by {who}"] += 1
                    if reason:
                        says = f"NOTICED, {says}, but should be without effect: {reason[0]}"
                elif reason:
                    count["without effect"] += 1
                    says = "without effect: " + reason[0]
                else:
                    count["NOT NOTICED"] += 1
                    says = "NOT NOTICED"
            print(f"{time.strftime('%H:%M', time.gmtime())} {number:3} {file}: {name}: {says}", flush=True)
    print(f"{len(chosen)} put in: " + ", ".join(f"{n} {what}" for what, n in count.items()))
    sys.exit(any(what.isupper() for what in count))


main()
