// SPDX-License-Identifier: GPL-2.0-or-later
//! The rules, as simply as possible: lists that are searched from end to end, and one thing after the
//! other. Nothing here is taken from the library but the names of the ways.

use smp_scheduling::way::{Evens, From, Many, Queues, Takes, Way, Which, Woken};
use smp_scheduling::{Next, Time, Why};

/// Where a task is: in exactly one place.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Nowhere,
    /// Somebody has the number, and has not started a task with it.
    Claimed,
    Runs(usize),
    /// This CPU is still on its stack.
    Left(usize, Why),
    Ready(usize),
    Sleeps,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Runs,
    /// On its own stack.
    Looks,
    Halted,
}

#[derive(Clone, Debug)]
pub struct Cpu {
    pub state: State,
    /// Halted, and a message is on its way.
    pub called: bool,
    /// Has noted that it has halted, and nobody has called it since.
    pub noted: bool,
    began: Time,
    compared: Time,
    /// Turns from then until it compares again. 0: the library has not said yet what it has drawn.
    distance: usize,
    /// It is on another stack, and `left` has to come first.
    pub switched: bool,
    /// How often it has noted that.
    pub halts: usize,
    /// Tasks that it has moved into its own queue. It calls others for them in `left`.
    pub moved: usize,
    /// So many at least.
    pub calls: usize,
    /// Times and tasks, in the order in which they are woken.
    sleepers: Vec<(Time, usize)>,
}

#[derive(Clone, Debug)]
pub struct Task {
    pub place: Place,
    pub wakeups: usize,
    last: usize,
    /// Went from one queue to another one, and has not run since.
    waits_there: bool,
    /// Who waits for its end.
    pub awaited: Option<usize>,
}

/// A lock that lets sleep, or a count.
#[derive(Clone, Debug, Default)]
pub struct Thing {
    pub holder: Option<usize>,
    pub there: usize,
    pub waits: Vec<usize>,
    /// For the lock that is handed over after one wakeup in vain: who was woken and has not come back yet,
    /// and who waits again.
    pub woken: Vec<usize>,
    pub again: Vec<usize>,
}

pub struct Rules {
    pub one: bool,
    pub takes: Option<Takes>,
    evens: Option<Evens>,
    woken: Woken,
    turn: Time,
    pub cpus: Vec<Cpu>,
    pub tasks: Vec<Task>,
    queues: Vec<Vec<usize>>,
    /// CPUs that a task was given to because they have halted. They have to be called.
    pub chosen: Vec<usize>,
    /// How often a task went from one queue to another one, and how often it had not run since the last
    /// time.
    pub moves: usize,
    pub moves_again: usize,
}

impl Rules {
    pub fn new<W: Way>(cpus: usize, tasks: usize, turn: Time) -> Self {
        let cpu = Cpu {
            state: State::Looks,
            called: false,
            noted: false,
            switched: false,
            halts: 0,
            moved: 0,
            calls: 0,
            began: 0,
            compared: 0,
            distance: W::EVENS.map_or(0, |evens| evens.every),
            sleepers: Vec::new(),
        };
        let task = Task {
            place: Place::Nowhere,
            wakeups: 0,
            last: 0,
            waits_there: false,
            awaited: None,
        };
        Self {
            one: W::QUEUES == Queues::One,
            takes: W::TAKES,
            evens: W::EVENS,
            woken: W::WOKEN,
            turn,
            cpus: vec![cpu; cpus],
            tasks: vec![task; tasks],
            queues: vec![Vec::new(); if W::QUEUES == Queues::One { 1 } else { cpus }],
            chosen: Vec::new(),
            moves: 0,
            moves_again: 0,
        }
    }

    pub fn running(&self, cpu: usize) -> Option<usize> {
        let runs = |task: &Task| task.place == Place::Runs(cpu);
        self.tasks.iter().position(runs)
    }

    /// The task whose stack this CPU still has to leave.
    fn leaves(&self, cpu: usize) -> Option<(usize, Why)> {
        let left = |(task, of): (usize, &Task)| match of.place {
            Place::Left(on, why) if on == cpu => Some((task, why)),
            _ => None,
        };
        self.tasks.iter().enumerate().find_map(left)
    }

    fn own(&self, cpu: usize) -> usize {
        if self.one { 0 } else { cpu }
    }

    /// The other CPUs, the one with the next number first.
    fn others(&self, cpu: usize) -> Vec<usize> {
        let all = self.queues.len();
        (1..all).map(|step| (cpu + step) % all).collect()
    }

    /// Of equally long ones the first after the own number.
    fn longest(&self, cpu: usize) -> Option<usize> {
        let others = self.others(cpu);
        let most = others.iter().map(|other| self.queues[*other].len()).max()?;
        let longest = |other: &usize| self.queues[*other].len() == most;
        others.into_iter().find(longest).filter(|_| most > 0)
    }

    pub fn next(&mut self, cpu: usize, why: Why, now: Time) -> Next {
        let old = self.running(cpu);
        if let Some(task) = old
            && matches!(why, Why::Sleeps | Why::SleepsUntil(_))
        {
            if self.tasks[task].wakeups > 0 {
                self.tasks[task].wakeups -= 1;
                return Next::Same;
            }
            if let Why::SleepsUntil(until) = why {
                let sleepers = &mut self.cpus[cpu].sleepers;
                let place = sleepers.iter().filter(|(time, _)| *time <= until).count();
                sleepers.insert(place, (until, task));
            }
        }
        let next = self.take(cpu, why, now);
        self.cpus[cpu].noted = false;
        self.cpus[cpu].began = now;
        if next.is_none() && matches!(why, Why::Idle | Why::GivesUp) {
            return Next::Same;
        }
        self.cpus[cpu].switched = true;
        if let Some(task) = old {
            self.tasks[task].place = Place::Left(cpu, why);
        }
        match next {
            Some(task) => {
                self.tasks[task].place = Place::Runs(cpu);
                self.tasks[task].last = cpu;
                self.tasks[task].waits_there = false;
                self.cpus[cpu].state = State::Runs;
                Next::Run(task)
            }
            None => {
                self.cpus[cpu].state = State::Looks;
                Next::Nothing
            }
        }
    }

    /// Takes the next one out of its queue.
    fn take(&mut self, cpu: usize, why: Why, now: Time) -> Option<usize> {
        let own = self.own(cpu);
        if let Some(evens) = self.evens
            && now >= self.cpus[cpu].compared + self.cpus[cpu].distance * self.turn
        {
            self.cpus[cpu].compared = now;
            if evens.around > 0 {
                self.cpus[cpu].distance = 0;
            }
            self.even_out(cpu, why, evens);
        }
        if self.queues[own].is_empty()
            && why != Why::GivesUp
            && let Some(takes) = self.takes
        {
            let from = match takes.from {
                From::Longest => self.longest(cpu),
                From::Next => {
                    let any = |other: &usize| !self.queues[*other].is_empty();
                    self.others(cpu).into_iter().find(any)
                }
            };
            if let Some(from) = from {
                let many = match takes.many {
                    Many::One => 1,
                    Many::Half => self.queues[from].len().div_ceil(2),
                };
                self.move_over(from, own, many, takes.which);
            }
        }
        (!self.queues[own].is_empty()).then(|| self.queues[own].remove(0))
    }

    /// Each of the others is taken to run one task more than lie in its queue.
    fn even_out(&mut self, cpu: usize, why: Why, evens: Evens) {
        let Some(other) = self.longest(cpu) else {
            return;
        };
        let length = self.queues[other].len();
        let own = self.queues[cpu].len();
        // If its task only gives up, it runs one more too.
        let more = (length + usize::from(why != Why::GivesUp)).saturating_sub(own);
        if more < evens.from {
            return;
        }
        // One that waits there since it was moved is left alone, unless this CPU has nothing else.
        let any = evens.again || (own == 0 && why != Why::GivesUp);
        let (wanted, others): (Vec<usize>, Vec<usize>) =
            (self.queues[other].iter()).partition(|task| any || !self.tasks[**task].waits_there);
        let many = (more / 2).max(1).min(wanted.len());
        if many > 0 {
            let stay = |task: &usize| wanted[many..].contains(task) || others.contains(task);
            let order = self.queues[other].clone();
            self.queues[other] = wanted[..many].to_vec();
            self.queues[other].extend(order.into_iter().filter(stay));
            self.move_over(other, cpu, many, Which::Oldest);
        }
    }

    /// They keep their order.
    fn move_over(&mut self, from: usize, to: usize, many: usize, which: Which) {
        let queue = &mut self.queues[from];
        let moved: Vec<usize> = match which {
            Which::Oldest => queue.drain(..many).collect(),
            Which::Newest => queue.drain(queue.len() - many..).collect(),
        };
        for task in &moved {
            let task = &mut self.tasks[*task];
            task.place = Place::Ready(to);
            self.moves_again += usize::from(task.waits_there);
            task.waits_there = true;
        }
        self.moves += many;
        // The next one to run is among them. For each other one it calls a CPU that has halted, as long as
        // there are some that no other CPU is about to call.
        let others_noted = self
            .others(to)
            .into_iter()
            .filter(|cpu| self.cpus[*cpu].noted);
        let noted = others_noted.count();
        let others = self.cpus.iter().filter(|cpu| cpu.moved > 0);
        let free = noted.saturating_sub(others.map(|cpu| cpu.calls).sum());
        self.cpus[to].moved = many - 1;
        self.cpus[to].calls = if self.takes.is_some() {
            free.min(many - 1)
        } else {
            0
        };
        self.queues[to].extend(moved);
    }

    /// Returns how many tasks have become ready by that.
    pub fn left(&mut self, cpu: usize) -> usize {
        self.cpus[cpu].switched = false;
        let Some((task, why)) = self.leaves(cpu) else {
            return 0;
        };
        let wakeups = self.tasks[task].wakeups;
        match why {
            Why::Ends => return self.set_free(cpu, task),
            Why::Sleeps | Why::SleepsUntil(_) if wakeups == 0 => {
                self.tasks[task].place = Place::Sleeps;
                return 0;
            }
            Why::Sleeps | Why::SleepsUntil(_) => self.tasks[task].wakeups -= 1,
            _ => {}
        }
        self.put(task, cpu);
        1
    }

    /// Nobody has the number any more, or the one that has waited for that. Returns how many tasks have
    /// become ready by that.
    pub fn set_free(&mut self, cpu: usize, task: usize) -> usize {
        let Some(waits) = self.tasks[task].awaited.take() else {
            self.tasks[task].place = Place::Nowhere;
            return 0;
        };
        self.tasks[task].place = Place::Claimed;
        self.wake(cpu, waits)
    }

    pub fn wake(&mut self, cpu: usize, task: usize) -> usize {
        if self.tasks[task].place != Place::Sleeps {
            self.tasks[task].wakeups += 1;
            return 0;
        }
        let last = self.tasks[task].last;
        let to = match self.woken {
            Woken::WhereItRan => last,
            Woken::WhereItIsWoken => cpu,
            Woken::ToHalted => {
                let noted = |cpu: &usize| self.cpus[*cpu].noted;
                let first = [last, cpu].into_iter().chain(0..self.cpus.len());
                let halted = first.into_iter().find(noted);
                if let Some(halted) = halted {
                    self.cpus[halted].noted = false;
                    if halted != cpu {
                        self.cpus[halted].called = true;
                        self.chosen.push(halted);
                    }
                }
                halted.unwrap_or(last)
            }
        };
        self.put(task, to);
        1
    }

    /// Whether a CPU that had halted, and starts a task in an interrupt, has called itself by that.
    pub fn calls_itself(&self, cpu: usize, on: usize) -> bool {
        self.one || self.takes.is_some() || cpu == on
    }

    pub fn start(&mut self, task: usize, on: usize) {
        self.tasks[task].last = on;
        // None is left from the task that had the number before.
        self.tasks[task].wakeups = 0;
        self.put(task, on);
    }

    fn put(&mut self, task: usize, on: usize) {
        let to = self.own(on);
        self.tasks[task].place = Place::Ready(to);
        self.queues[to].push(task);
    }

    /// Whether something is ready that this CPU could run, now or after it has compared.
    pub fn something_for(&self, cpu: usize) -> bool {
        if self.takes.is_some() || self.evens.is_some() {
            self.queues.iter().any(|queue| !queue.is_empty())
        } else {
            !self.queues[self.own(cpu)].is_empty()
        }
    }

    /// Whether nothing is ready that this CPU could run.
    pub fn nothing_for(&self, cpu: usize) -> bool {
        if self.takes.is_some() {
            self.queues.iter().all(Vec::is_empty)
        } else {
            self.queues[self.own(cpu)].is_empty()
        }
    }

    /// No CPU stays halted while a task is ready that it could run: for each of those tasks another CPU
    /// is on its way, one that looks or one that is called.
    pub fn nobody_is_forgotten(&self) -> Result<(), String> {
        let forgotten = |cpu: &usize| {
            let of = &self.cpus[*cpu];
            of.state == State::Halted && !of.called
        };
        let Some(cpu) = (0..self.cpus.len())
            .filter(forgotten)
            .find(|cpu| !self.nothing_for(*cpu))
        else {
            return Ok(());
        };
        let on_the_way = self.cpus.iter().map(|cpu| {
            let looks = cpu.state == State::Looks || cpu.state == State::Halted && cpu.called;
            usize::from(looks) + cpu.moved
        });
        let ready: usize = self.queues.iter().map(Vec::len).sum();
        if (self.one || self.takes.is_some()) && ready <= on_the_way.sum() {
            return Ok(());
        }
        Err(format!("CPU {cpu} stays halted, and a task is ready"))
    }

    /// After `next`. What is drawn by chance the library says, and only what is allowed is taken over.
    pub fn evens_at(&mut self, cpu: usize, library: Option<Time>) -> Option<Time> {
        let evens = self.evens?;
        let of = &mut self.cpus[cpu];
        if of.distance == 0 {
            // Without a length of the turn all are the same.
            let turns = library?
                .saturating_sub(of.compared)
                .checked_div(self.turn)
                .unwrap_or(evens.every);
            of.distance = turns.clamp(evens.every - evens.around, evens.every + evens.around);
        }
        Some(of.compared + of.distance * self.turn)
    }

    pub fn due(&self, cpu: usize) -> Option<Time> {
        let of = &self.cpus[cpu];
        let compares = match (of.state, self.evens) {
            (State::Runs, _) => Some(of.began + self.turn),
            (_, Some(_)) if self.takes.is_none() => Some(of.compared + of.distance * self.turn),
            _ => None,
        };
        let wakes = of.sleepers.first().map(|(time, _)| *time);
        compares.into_iter().chain(wakes).min()
    }

    /// Returns how many tasks have become ready, and whether the turn is over.
    pub fn timer(&mut self, cpu: usize, now: Time) -> (usize, bool) {
        let mut ready = 0;
        while let Some((time, task)) = self.cpus[cpu].sleepers.first().copied()
            && time <= now
        {
            self.cpus[cpu].sleepers.remove(0);
            ready += self.wake(cpu, task);
        }
        let of = &self.cpus[cpu];
        (
            ready,
            of.state == State::Runs && of.began + self.turn <= now,
        )
    }

    /// Whether all CPUs have halted, and none has a timer that wakes a task.
    pub fn only_waits(&self) -> bool {
        (self.cpus.iter()).all(|cpu| cpu.noted && cpu.sleepers.is_empty())
    }

    pub fn is_timed(&self, task: usize) -> bool {
        let here = |cpu: &Cpu| cpu.sleepers.iter().any(|(_, sleeper)| *sleeper == task);
        self.cpus.iter().any(here)
    }

    /// `gets` says whether the task gets it, if nobody has given it to it already.
    pub fn has_it_or_waits(thing: &mut Thing, task: usize, gets: bool) -> bool {
        let noted = thing.waits.contains(&task);
        let was_woken = thing.woken.contains(&task);
        thing.woken.retain(|other| *other != task);
        if gets {
            thing.waits.retain(|other| *other != task);
            thing.again.retain(|other| *other != task);
        } else if was_woken {
            thing.waits.insert(0, task);
            thing.again.push(task);
        } else if !noted {
            thing.waits.push(task);
        }
        gets
    }
}
