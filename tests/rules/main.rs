// SPDX-License-Identifier: GPL-2.0-or-later
//! Long random sequences of calls, one after the other, to the library and to a slow second version that
//! was written from the rules. After each call both have to say the same.
//!
//! What lies between two steps of two CPUs at the same time is not seen here, that is what the explorer
//! is for. Here there are more CPUs, more tasks, and all ways.
//!
//! `<way> <seed>` runs one sequence and prints it.

mod model;
mod random;

use std::array;
use std::env;
use std::fmt::Debug;
use std::mem;
use std::panic::{self, AssertUnwindSafe};
use std::process::ExitCode;
use std::time::Instant;

use model::{Place, Rules, State, Thing};
use random::Random;
use smp_locks::memory::Real;
use smp_locks::ticket::Ticket;
use smp_scheduling::sleeping::{Count, SleepingLock, handed};
use smp_scheduling::waiters::Waiters;
use smp_scheduling::way::{
    Both, EVENS, EveningOut, Evens, Fixed, From, Halted, LockHeld, Many, OneQueue, PassedOver,
    Queues, Saved, TAKES, Takes, Taking, WaitedFor, Way, Which, Woken,
};
use smp_scheduling::{Calls, Here, Next, Place as At, Scheduler, Time, Why};

type L = Ticket<Real>;

/// What a task has asked for and not got. It asks again when it runs again.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wants {
    Free,
    Handed,
    HandedAfterOne,
    One,
    End(usize),
    /// To note in the list that it waits, and after that to look whether it has to.
    Note,
    Look,
}

struct Compared<W: Way, const CPUS: usize, const TASKS: usize> {
    library: Box<Scheduler<Real, L, W, CPUS, TASKS>>,
    free: Box<SleepingLock<Real, L, CPUS, { handed::NEVER }>>,
    handed: Box<SleepingLock<Real, L, CPUS, { handed::ALWAYS }>>,
    after_one: Box<SleepingLock<Real, L, CPUS, { handed::AFTER_ONE }>>,
    count: Box<Count<Real, L, CPUS>>,
    waiters: Box<Waiters<Real, L, CPUS>>,
    rules: Rules,
    free_by_rules: Thing,
    handed_by_rules: Thing,
    after_one_by_rules: Thing,
    count_by_rules: Thing,
    waiters_by_rules: Thing,
    wants: [Option<Wants>; TASKS],
    /// A number that a task has claimed, and with which it has not started anything yet.
    claimed: [Option<usize>; TASKS],
    random: Random,
    now: Time,
    prints: bool,
    moves: usize,
    /// For each CPU how often the others had halted when it asked what is next.
    halts: [[usize; CPUS]; CPUS],
    /// For the lock that is handed over after one wakeup in vain: how often a task was woken for it, and
    /// who has got it since the task waits again.
    woken: [usize; TASKS],
    before: [Vec<usize>; TASKS],
}

impl<W: Way, const CPUS: usize, const TASKS: usize> Compared<W, CPUS, TASKS> {
    fn new(seed: u64, prints: bool) -> Self {
        let mut random = Random::new(seed);
        let turn = random.below(6);
        let library: Box<Scheduler<Real, L, W, CPUS, TASKS>> = Box::new(Scheduler::NEW);
        library.set_turn(turn);
        Self {
            library,
            free: Box::new(SleepingLock::NEW),
            handed: Box::new(SleepingLock::NEW),
            after_one: Box::new(SleepingLock::NEW),
            count: Box::new(Count::NEW),
            waiters: Box::new(Waiters::NEW),
            rules: Rules::new::<W>(CPUS, TASKS, turn),
            free_by_rules: Thing::default(),
            handed_by_rules: Thing::default(),
            after_one_by_rules: Thing::default(),
            count_by_rules: Thing::default(),
            waiters_by_rules: Thing::default(),
            wants: [None; TASKS],
            claimed: [None; TASKS],
            random,
            now: 0,
            prints,
            moves: 0,
            halts: [[0; CPUS]; CPUS],
            woken: [0; TASKS],
            before: [const { Vec::new() }; TASKS],
        }
    }

    fn same<T: PartialEq + Debug>(&self, cpu: usize, what: &str, library: T, rules: T) -> T {
        if self.prints {
            println!("{} CPU {cpu}: {what}: {library:?}", self.now);
        }
        assert_eq!(
            library, rules,
            "CPU {cpu}: {what}, the library and the rules"
        );
        library
    }

    /// `ready` tasks have become ready on this CPU, and the library says that these have to be called.
    fn call(&mut self, cpu: usize, what: &str, calls: Calls, ready: usize) {
        let called: Vec<usize> = calls.collect();
        if self.prints {
            println!(
                "{} CPU {cpu}: {what}: {ready} ready, calls {called:?}",
                self.now
            );
        }
        // With one queue a CPU that had halted, and wakes in an interrupt, takes the first one itself.
        let itself = ready > 0 && self.rules.one && mem::take(&mut self.rules.cpus[cpu].noted);
        assert!(
            called.len() + usize::from(itself) <= ready,
            "{what}: {ready} ready, calls {called:?}"
        );
        let mut chosen = mem::take(&mut self.rules.chosen);
        for other in called {
            assert_ne!(other, cpu, "{what}: a CPU calls itself");
            if let Some(place) = chosen.iter().position(|one| *one == other) {
                chosen.remove(place);
                continue;
            }
            let of = &mut self.rules.cpus[other];
            assert!(of.noted, "{what}: CPU {other} has not halted");
            of.noted = false;
            of.called = true;
        }
        assert!(
            chosen.is_empty(),
            "{what}: CPU {chosen:?} has got a task and is not called"
        );
    }

    fn step(&mut self) {
        self.now += [0, 0, 0, 1, 1, 2, 7][self.random.below(7)];
        let cpu = self.random.below(CPUS);
        // SAFETY: one thread does everything, one call after the other, and the scheduler lies in a box.
        let library: *const Scheduler<Real, L, W, CPUS, TASKS> = &*self.library;
        // SAFETY: as above, it lives as long as `self`.
        let here = unsafe { (*library).here(cpu) };
        let holder = self.after_one_by_rules.holder;
        if self.rules.cpus[cpu].switched {
            self.leave(&here, cpu);
        } else {
            match self.rules.cpus[cpu].state {
                State::Runs => self.run(&here, cpu),
                State::Looks => self.look(&here, cpu),
                State::Halted => self.interrupt(&here, cpu),
            }
        }
        self.same(cpu, "running", here.running(), self.rules.running(cpu));
        if !self.rules.cpus[cpu].switched {
            self.same(cpu, "due", here.due(), self.rules.due(cpu));
        }
        if let Err(text) = self.rules.nobody_is_forgotten() {
            panic!("{text}");
        }
        if self.after_one_by_rules.holder != holder {
            self.after_one_goes_on();
        }
    }

    /// What `handed::AFTER_ONE` promises. Somebody else has the lock now, or nobody.
    fn after_one_goes_on(&mut self) {
        let Thing { holder, again, .. } = &self.after_one_by_rules;
        for (task, before) in self.before.iter_mut().enumerate() {
            if !again.contains(&task) {
                before.clear();
                continue;
            }
            let holder = holder.expect("as long as one waits again it is not free");
            assert!(!before.contains(&holder), "{holder} twice before {task}");
            before.push(holder);
            assert!(before.len() <= TASKS - 2, "{before:?} before {task}");
        }
        if let Some(holder) = *holder {
            assert!(self.woken[holder] <= 2, "{holder} is woken too often");
            self.woken[holder] = 0;
        }
    }

    fn change(&mut self, here: &Here<'_, Real, L, W, CPUS, TASKS>, cpu: usize, why: Why) {
        self.moves += 1;
        self.halts[cpu] = array::from_fn(|cpu| self.rules.cpus[cpu].halts);
        let next = here.next(why, self.now);
        let rules = self.rules.next(cpu, why, self.now);
        let next = self.same(cpu, &format!("next, {why:?}"), next, rules);
        // SAFETY: as in `step`, and no other CPU does anything.
        let evens_at = unsafe { self.library.evens_at(cpu) };
        let allowed = self.rules.evens_at(cpu, evens_at);
        self.same(cpu, "compares again", evens_at, allowed);
        // The other forms let nobody else in before that.
        if next != Next::Same && !matches!(W::SAVED, Saved::PutBackByLeft) {
            self.leave(here, cpu);
        }
    }

    fn leave(&mut self, here: &Here<'_, Real, L, W, CPUS, TASKS>, cpu: usize) {
        let calls = here.left();
        let moved = mem::take(&mut self.rules.cpus[cpu].moved);
        if moved > 0 {
            // Whom to call was settled in `next`. If that one has halted once more since, it has looked
            // before, and its new note is for others.
            let (count, ready) = (calls.count(), moved + self.rules.left(cpu));
            let least = self.rules.cpus[cpu].calls;
            assert!(
                (least..=ready).contains(&count),
                "left: {ready} ready, calls {count}, at least {least}"
            );
            // If its task has ended, one that waited for that can have gone to a CPU that has halted.
            for chosen in mem::take(&mut self.rules.chosen) {
                assert!(
                    calls.into_iter().any(|called| called == chosen),
                    "left: CPU {chosen} has got a task and is not called"
                );
            }
            for other in calls {
                let of = &mut self.rules.cpus[other];
                of.called |= of.state == State::Halted;
                of.noted &= of.halts > self.halts[cpu][other];
            }
            return;
        }
        let ready = self.rules.left(cpu);
        self.call(cpu, "left", calls, ready);
    }

    fn look(&mut self, here: &Here<'_, Real, L, W, CPUS, TASKS>, cpu: usize) {
        if self.random.one_in(2) {
            return self.change(here, cpu, Why::Idle);
        }
        let halts = self.rules.nothing_for(cpu);
        if self.same(cpu, "about to halt", here.about_to_halt(), halts) {
            self.rules.cpus[cpu].state = State::Halted;
            self.rules.cpus[cpu].noted = true;
            self.rules.cpus[cpu].halts += 1;
            if W::QUEUES == Queues::One {
                self.same(
                    cpu,
                    "only waits",
                    here.only_waits(CPUS),
                    self.rules.only_waits(),
                );
            }
        }
    }

    /// Ends the halt, and then the CPU looks.
    fn interrupt(&mut self, here: &Here<'_, Real, L, W, CPUS, TASKS>, cpu: usize) {
        if self.random.one_in(2) && !self.rules.cpus[cpu].called {
            return;
        }
        match self.random.below(4) {
            0 => self.wake_any(here, cpu),
            1 => self.timer(here, cpu),
            _ => {}
        }
        self.rules.cpus[cpu].state = State::Looks;
        self.rules.cpus[cpu].called = false;
        self.change(here, cpu, Why::Idle);
    }

    fn timer(&mut self, here: &Here<'_, Real, L, W, CPUS, TASKS>, cpu: usize) {
        let timer = here.timer(self.now);
        let (ready, over) = self.rules.timer(cpu, self.now);
        self.call(cpu, "timer", timer.calls, ready);
        self.same(cpu, "over", timer.over, over);
    }

    /// At any time, also if it waits for something else. Only who sleeps until a time is not woken.
    fn wake_any(&mut self, here: &Here<'_, Real, L, W, CPUS, TASKS>, cpu: usize) {
        let task = self.random.below(TASKS);
        let there = !matches!(
            self.rules.tasks[task].place,
            Place::Nowhere | Place::Claimed | Place::Left(_, Why::Ends)
        );
        if there && !self.rules.is_timed(task) {
            let ready = self.rules.wake(cpu, task);
            self.call(cpu, &format!("wakes {task}"), here.wake(task), ready);
        }
    }

    /// Whether the task gets a lock without waiting. Also if others wait, but it is in no list itself.
    fn takes_if_free(
        &mut self,
        here: &Here<'_, Real, L, W, CPUS, TASKS>,
        cpu: usize,
        task: usize,
        wants: Wants,
    ) -> bool {
        let thing = match wants {
            Wants::Free => &mut self.free_by_rules,
            Wants::Handed => &mut self.handed_by_rules,
            Wants::HandedAfterOne => &mut self.after_one_by_rules,
            _ => return false,
        };
        if thing.waits.contains(&task) || self.random.one_in(2) {
            return false;
        }
        let gets = thing.holder.is_none();
        if gets {
            thing.holder = Some(task);
            thing.woken.retain(|other| *other != task);
        }
        let library = match wants {
            Wants::Free => self.free.take_if_free(here),
            Wants::Handed => self.handed.take_if_free(here),
            _ => self.after_one.take_if_free(here),
        };
        let what = format!("task {task} asks without waiting, {wants:?}");
        self.same(cpu, &what, library, gets)
    }

    fn ask(
        &mut self,
        here: &Here<'_, Real, L, W, CPUS, TASKS>,
        cpu: usize,
        task: usize,
        wants: Wants,
    ) {
        if self.takes_if_free(here, cpu, task, wants) {
            self.wants[task] = None;
            return;
        }
        let (library, rules) = match wants {
            Wants::Free => {
                let thing = &mut self.free_by_rules;
                let gets = thing.holder.is_none();
                if gets {
                    thing.holder = Some(task);
                }
                (
                    self.free.take(here),
                    Rules::has_it_or_waits(thing, task, gets),
                )
            }
            Wants::Handed => {
                let thing = &mut self.handed_by_rules;
                let gets = thing.holder.is_none() || thing.holder == Some(task);
                if gets {
                    thing.holder = Some(task);
                }
                (
                    self.handed.take(here),
                    Rules::has_it_or_waits(thing, task, gets),
                )
            }
            Wants::HandedAfterOne => {
                let thing = &mut self.after_one_by_rules;
                let gets = thing.holder.is_none() || thing.holder == Some(task);
                if gets {
                    thing.holder = Some(task);
                }
                (
                    self.after_one.take(here),
                    Rules::has_it_or_waits(thing, task, gets),
                )
            }
            Wants::One => {
                let thing = &mut self.count_by_rules;
                let gets = thing.there > 0;
                thing.there -= usize::from(gets);
                (
                    self.count.take(here),
                    Rules::has_it_or_waits(thing, task, gets),
                )
            }
            Wants::End(other) => {
                let of = &mut self.rules.tasks[other];
                // After the end the number is the caller's.
                let gets = of.place == Place::Nowhere
                    || of.awaited != Some(task) && self.wants[task].is_some();
                if gets {
                    of.place = Place::Claimed;
                } else {
                    of.awaited = Some(task);
                }
                (here.claim_at_the_end(other), gets)
            }
            Wants::Note => {
                self.waiters.enter(here);
                Rules::has_it_or_waits(&mut self.waiters_by_rules, task, false);
                self.wants[task] = Some(Wants::Look);
                return;
            }
            Wants::Look if self.random.one_in(2) => {
                self.wants[task] = Some(Wants::Note);
                return self.change(here, cpu, Why::Sleeps);
            }
            Wants::Look => {
                let waits = &mut self.waiters_by_rules.waits;
                let noted = waits.contains(&task);
                waits.retain(|other| *other != task);
                self.wants[task] = None;
                if !self.same(cpu, "leaves the list", self.waiters.leave(here), noted) {
                    // Its wakeup has come.
                    self.change(here, cpu, Why::Sleeps);
                }
                return;
            }
        };
        let has_it = self.same(cpu, &format!("task {task} asks, {wants:?}"), library, rules);
        self.wants[task] = (!has_it).then_some(wants);
        if !has_it {
            self.change(here, cpu, Why::Sleeps);
        } else if let Wants::End(other) = wants {
            self.claimed[task] = Some(other);
            self.uses_number(here, cpu, task);
        }
    }

    /// Those who have noted that they wait: the first, or all.
    fn wake_noted(&mut self, here: &Here<'_, Real, L, W, CPUS, TASKS>, cpu: usize) {
        let all = self.random.one_in(2);
        let waits = &mut self.waiters_by_rules.waits;
        let many = if all { waits.len() } else { waits.len().min(1) };
        let woken: Vec<usize> = waits.drain(..many).collect();
        let ready = woken.iter().map(|task| self.rules.wake(cpu, *task)).sum();
        if all {
            self.call(cpu, "wakes all", self.waiters.wake_all(here), ready);
        } else {
            self.call(cpu, "wakes the first", self.waiters.wake_first(here), ready);
        }
    }

    fn give_one(&mut self, here: &Here<'_, Real, L, W, CPUS, TASKS>, cpu: usize) {
        let thing = &mut self.count_by_rules;
        thing.there += 1;
        let first = (!thing.waits.is_empty()).then(|| thing.waits.remove(0));
        let ready = first.map_or(0, |first| self.rules.wake(cpu, first));
        self.call(cpu, "gives one", self.count.give(here), ready);
    }

    /// Starts a task with the number that this one has claimed, or gives it back.
    fn uses_number(&mut self, here: &Here<'_, Real, L, W, CPUS, TASKS>, cpu: usize, task: usize) {
        let Some(number) = self.claimed[task].take() else {
            return;
        };
        if self.random.one_in(2) {
            return self.start(here, cpu, number);
        }
        let ready = self.rules.set_free(cpu, number);
        let calls = here.give_back(number);
        self.call(cpu, &format!("gives {number} back"), calls, ready);
    }

    fn start(&mut self, here: &Here<'_, Real, L, W, CPUS, TASKS>, cpu: usize, task: usize) {
        let on = self.random.below(CPUS);
        self.rules.start(task, on);
        let calls = here.start(task, on);
        if calls.is_empty() && self.rules.calls_itself(cpu, on) {
            self.rules.cpus[cpu].noted = false;
        }
        self.call(cpu, &format!("starts {task} on {on}"), calls, 1);
    }

    fn give_back(&mut self, here: &Here<'_, Real, L, W, CPUS, TASKS>, cpu: usize, task: usize) {
        if self.free_by_rules.holder == Some(task) {
            let thing = &mut self.free_by_rules;
            thing.holder = None;
            let first = (!thing.waits.is_empty()).then(|| thing.waits.remove(0));
            let ready = first.map_or(0, |first| self.rules.wake(cpu, first));
            self.call(cpu, "gives back, free", self.free.give_back(here), ready);
        }
        if self.handed_by_rules.holder == Some(task) {
            let thing = &mut self.handed_by_rules;
            let first = (!thing.waits.is_empty()).then(|| thing.waits.remove(0));
            thing.holder = first;
            let ready = first.map_or(0, |first| self.rules.wake(cpu, first));
            self.call(
                cpu,
                "gives back, handed over",
                self.handed.give_back(here),
                ready,
            );
        }
        if self.after_one_by_rules.holder == Some(task) {
            let thing = &mut self.after_one_by_rules;
            let first = (!thing.waits.is_empty()).then(|| thing.waits.remove(0));
            let again = first.filter(|first| thing.again.contains(first));
            thing.holder = again;
            thing.again.retain(|other| Some(*other) != again);
            thing.woken.extend(first.filter(|_| again.is_none()));
            if let Some(first) = first {
                self.woken[first] += 1;
            }
            let ready = first.map_or(0, |first| self.rules.wake(cpu, first));
            let calls = self.after_one.give_back(here);
            self.call(cpu, "gives back, handed over after one", calls, ready);
        }
    }

    fn run(&mut self, here: &Here<'_, Real, L, W, CPUS, TASKS>, cpu: usize) {
        let task = self.rules.running(cpu).expect("one runs");
        if let Some(wants) = self.wants[task] {
            return self.ask(here, cpu, task, wants);
        }
        let holds = |thing: &Thing| thing.holder == Some(task);
        let has_one = holds(&self.free_by_rules)
            || holds(&self.handed_by_rules)
            || holds(&self.after_one_by_rules);
        match self.random.below(19) {
            0..3 => self.change(here, cpu, Why::GivesUp),
            3 => self.change(here, cpu, Why::Sleeps),
            4 => {
                let until = self.now + self.random.below(12);
                // A wakeup that has come before ends this at once.
                self.change(here, cpu, Why::SleepsUntil(until));
            }
            5 => {
                self.give_back(here, cpu, task);
                self.uses_number(here, cpu, task);
                self.change(here, cpu, Why::Ends);
            }
            6..8 => self.wake_any(here, cpu),
            8 | 9 => {
                let other = self.random.below(TASKS);
                let free = self.rules.tasks[other].place == Place::Nowhere;
                if self.claimed[task].is_some() {
                    self.uses_number(here, cpu, task);
                } else if self.same(cpu, &format!("claims {other}"), here.claim(other), free) {
                    self.rules.tasks[other].place = Place::Claimed;
                    self.claimed[task] = Some(other);
                    if self.random.one_in(2) {
                        self.uses_number(here, cpu, task);
                    }
                }
            }
            10 => self.timer(here, cpu),
            11 if !has_one => self.ask(here, cpu, task, Wants::Free),
            12 if !has_one => self.ask(here, cpu, task, Wants::Handed),
            16 if !has_one => self.ask(here, cpu, task, Wants::HandedAfterOne),
            13 if !has_one => self.ask(here, cpu, task, Wants::One),
            14 => self.give_one(here, cpu),
            17 if !has_one => self.ask(here, cpu, task, Wants::Note),
            18 => self.wake_noted(here, cpu),
            15 if !has_one => {
                // Rather one that somebody has claimed: those are few.
                let claimed = self.claimed.iter().flatten().copied().max();
                let other = claimed.unwrap_or_else(|| self.random.below(TASKS));
                // Two that wait for the same end, and one that waits for itself, are not allowed. And no
                // circle: otherwise most of a sequence is the same question again and again.
                if other > task
                    && !has_one
                    && self.claimed[task].is_none()
                    && !self.wants.contains(&Some(Wants::End(other)))
                {
                    self.ask(here, cpu, task, Wants::End(other));
                }
            }
            _ => self.give_back(here, cpu, task),
        }
    }

    /// Some begin, and some begin again whenever all have ended.
    fn all(&mut self, steps: usize) {
        for step in 0..steps {
            let nobody = (self.rules.tasks.iter()).all(|task| task.place == Place::Nowhere);
            if nobody || step == 0 || self.stands_still() {
                self.start_from_outside();
            }
            self.step();
            self.look_from_outside(step);
        }
    }

    /// At another task and another CPU each time.
    fn look_from_outside(&self, step: usize) {
        let (task, cpu) = (step % TASKS, step % CPUS);
        // SAFETY: as in `step`, and no other CPU does anything.
        let library = unsafe { self.library.place(task) };
        let rules = match self.rules.tasks[task].place {
            Place::Nowhere => At::Free,
            Place::Claimed | Place::Ready(_) => At::Ready,
            Place::Runs(on) => At::Runs(on),
            Place::Left(on, _) => At::Leaves(on),
            Place::Sleeps => At::Sleeps,
        };
        assert_eq!(
            library, rules,
            "where task {task} is, the library and the rules"
        );
        // SAFETY: as in `step`.
        let ready = unsafe { self.library.here(cpu) }.is_ready_for(cpu);
        let rules = self.rules.something_for(cpu);
        assert_eq!(
            ready, rules,
            "ready for CPU {cpu}, the library and the rules"
        );
    }

    /// All that are there sleep. Something from outside has to come.
    fn stands_still(&self) -> bool {
        (self.rules.tasks.iter()).all(|task| matches!(task.place, Place::Nowhere | Place::Sleeps))
    }

    fn start_from_outside(&mut self) {
        let library: *const Scheduler<Real, L, W, CPUS, TASKS> = &*self.library;
        let cpu = self.random.below(CPUS);
        // SAFETY: as in `step`.
        let here = unsafe { (*library).here(cpu) };
        if self.rules.cpus[cpu].switched {
            return;
        }
        for task in 0..TASKS {
            if self.random.one_in(2) && self.rules.tasks[task].place == Place::Nowhere {
                assert!(here.claim(task), "number {task} is free");
                self.start(&here, cpu, task);
            } else if self.rules.tasks[task].place == Place::Sleeps && !self.rules.is_timed(task) {
                let ready = self.rules.wake(cpu, task);
                self.call(cpu, &format!("wakes {task}"), here.wake(task), ready);
            }
        }
        for _ in 0..self.count_by_rules.waits.len() {
            self.give_one(&here, cpu);
        }
        // An interrupt: a CPU that had halted looks now.
        if self.rules.cpus[cpu].state == State::Halted {
            self.rules.cpus[cpu].state = State::Looks;
            self.rules.cpus[cpu].called = false;
            self.change(&here, cpu, Why::Idle);
        }
    }
}

const STEPS: usize = 4000;

/// Returns how many times a CPU has asked what is next.
fn run<W: Way, const CPUS: usize, const TASKS: usize>(
    seed: u64,
    prints: bool,
) -> Result<usize, String> {
    panic::catch_unwind(AssertUnwindSafe(|| {
        let mut both = Compared::<W, CPUS, TASKS>::new(seed, prints);
        both.all(STEPS);
        both.moves
    }))
    .map_err(|what| {
        let text = what.downcast_ref::<String>().cloned();
        text.or_else(|| what.downcast_ref::<&str>().map(|text| (*text).into()))
            .unwrap_or_default()
    })
}

struct Sizes {
    name: String,
    run: fn(u64, bool) -> Result<usize, String>,
}

fn sizes<W: Way>(name: &str) -> Vec<Sizes> {
    let of = |size: &str, run| Sizes {
        name: format!("{name}-{size}"),
        run,
    };
    vec![
        of("1-4", run::<W, 1, 4>),
        of("2-3", run::<W, 2, 3>),
        of("3-10", run::<W, 3, 10>),
        of("8-6", run::<W, 8, 6>),
        of("8-24", run::<W, 8, 24>),
    ]
}

macro_rules! ways {
    ($($name:ident { $($constant:ident: $type:ty = $value:expr,)* })*) => {
        $(
            struct $name;

            impl Way for $name {
                const QUEUES: Queues = Queues::Each;
                $(const $constant: $type = $value;)*
            }
        )*
    };
}

ways! {
    TakingHalf {
        TAKES: Option<Takes> = Some(Takes { many: Many::Half, ..TAKES }),
    }
    TakingNewest {
        TAKES: Option<Takes> = Some(Takes { which: Which::Newest, from: From::Next, ..TAKES }),
    }
    TakingHalfOfNewest {
        TAKES: Option<Takes> = Some(Takes { many: Many::Half, which: Which::Newest, from: From::Next }),
    }
    TakingOneWord {
        TAKES: Option<Takes> = Some(TAKES),
        HALTED: Halted = Halted::OneWord,
    }
    TakingWhereWoken {
        TAKES: Option<Takes> = Some(TAKES),
        WOKEN: Woken = Woken::WhereItIsWoken,
    }
    TakingToHalted {
        TAKES: Option<Takes> = Some(TAKES),
        WOKEN: Woken = Woken::ToHalted,
    }
    EveningOutToHalted {
        EVENS: Option<Evens> = Some(Evens { every: 1, from: 2, ..EVENS }),
        WOKEN: Woken = Woken::ToHalted,
    }
    EveningOutAgain {
        EVENS: Option<Evens> = Some(Evens { again: true, ..EVENS }),
    }
    EveningOutByChance {
        EVENS: Option<Evens> = Some(Evens { around: 2, ..EVENS }),
    }
    BothOneWord {
        TAKES: Option<Takes> = Some(TAKES),
        EVENS: Option<Evens> = Some(EVENS),
        HALTED: Halted = Halted::OneWord,
    }
    BothHalf {
        TAKES: Option<Takes> = Some(Takes { many: Many::Half, ..TAKES }),
        EVENS: Option<Evens> = Some(EVENS),
    }
}

fn all() -> Vec<Sizes> {
    [
        sizes::<OneQueue>("one-queue"),
        sizes::<PassedOver>("passed-over"),
        sizes::<WaitedFor>("waited-for"),
        sizes::<LockHeld>("lock-held"),
        sizes::<Fixed>("fixed"),
        sizes::<Taking>("taking"),
        sizes::<TakingHalf>("taking-half"),
        sizes::<TakingNewest>("taking-newest"),
        sizes::<TakingHalfOfNewest>("taking-half-of-newest"),
        sizes::<TakingOneWord>("taking-one-word"),
        sizes::<TakingWhereWoken>("taking-where-woken"),
        sizes::<TakingToHalted>("taking-to-halted"),
        sizes::<EveningOut>("evening-out"),
        sizes::<EveningOutAgain>("evening-out-again"),
        sizes::<EveningOutByChance>("evening-out-by-chance"),
        sizes::<EveningOutToHalted>("evening-out-to-halted"),
        sizes::<Both>("both"),
        sizes::<BothOneWord>("both-one-word"),
        sizes::<BothHalf>("both-half"),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if let [name, seed] = &args[..] {
        let all = all();
        let one = all.iter().find(|one| one.name == *name);
        let (Some(one), Ok(seed)) = (one, seed.parse()) else {
            println!("<way>-<CPUs>-<tasks> <seed>");
            return ExitCode::FAILURE;
        };
        println!("{:?}", (one.run)(seed, true));
        return ExitCode::SUCCESS;
    }
    let seeds = args
        .first()
        .and_then(|seeds| seeds.parse().ok())
        .unwrap_or(100);
    panic::set_hook(Box::new(|_| {}));
    let start = Instant::now();
    let (mut moves, mut bad) = (0, 0);
    let all = all();
    for one in &all {
        let mut of_this = 0;
        for seed in 1..=seeds {
            match (one.run)(seed, false) {
                Ok(count) => of_this += count,
                Err(text) => {
                    println!("{} {seed}: {text}", one.name);
                    bad += 1;
                    break;
                }
            }
        }
        moves += of_this;
    }
    println!(
        "{} of {} the same as the rules, {seeds} sequences of {STEPS} steps each, {moves} times `next`, {:.1?}",
        all.len() - bad,
        all.len(),
        start.elapsed()
    );
    ExitCode::from(u8::from(bad > 0))
}
