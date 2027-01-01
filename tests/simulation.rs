// SPDX-License-Identifier: GPL-2.0-or-later
//! The library with a clock of its own: many tasks, long times. Prints tables.
//!
//! Switching, messages and the library take no time here, and a task is as fast on another CPU as on the
//! one where it ran before. So this shows only what the order of the tasks does.
//!
//! The slow second version runs along, and has to decide the same each time.

#[path = "rules/model.rs"]
#[allow(dead_code)]
mod model;
#[path = "rules/random.rs"]
#[allow(dead_code)]
mod random;

use std::process::ExitCode;

use model::{Rules, State};
use random::Random;
use smp_locks::memory::Real;
use smp_locks::ticket::Ticket;
use smp_scheduling::way::{
    Both, EVENS, EveningOut, Evens, Fixed, From, Many, OneQueue, Queues, TAKES, Takes, Taking, Way,
    Which, Woken,
};
use smp_scheduling::{Calls, Here, Next, Scheduler, Time, Why};

const TURN: Time = 1000;

#[derive(Clone, Copy)]
enum Kind {
    /// Never ends and never sleeps.
    Steady,
    /// So much work, then it ends.
    Once(Time),
    /// Works and sleeps for so long, again and again. Each time half as long to one and a half times.
    Naps { work: Time, sleep: Time },
}

struct Job {
    kind: Kind,
    /// Until it sleeps or ends.
    left: Time,
    got: Time,
    /// When it wanted to run again.
    woken: Option<Time>,
    last: Option<usize>,
    moves: usize,
}

#[derive(Clone, Copy, Default)]
struct Core {
    /// A task, and since when.
    runs: Option<(usize, Time)>,
    called: Option<Time>,
}

struct Simulation<W: Way, const CPUS: usize, const TASKS: usize> {
    /// Each timer comes late, by a random time up to this.
    latest: Time,
    late: [Time; CPUS],
    library: Box<Scheduler<Real, Ticket<Real>, W, CPUS, TASKS>>,
    rules: Rules,
    jobs: Vec<Job>,
    cores: [Core; CPUS],
    random: Random,
    now: Time,
    /// From the time at which a task wanted to run again until it did.
    waits: Vec<Time>,
    messages: usize,
    /// Since when a CPU has halted while a task is ready that it could run, and the longest time that this
    /// was so for one CPU.
    idle: [Option<Time>; CPUS],
    idle_most: Time,
}

type At<'a, W, const CPUS: usize, const TASKS: usize> =
    Here<'a, Real, Ticket<Real>, W, CPUS, TASKS>;

impl<W: Way, const CPUS: usize, const TASKS: usize> Simulation<W, CPUS, TASKS> {
    /// `on` says where a task is started.
    fn new(kinds: &[Kind], on: impl Fn(usize) -> usize, seed: u64) -> Self {
        assert!(kinds.len() <= TASKS);
        let library: Box<Scheduler<_, _, W, CPUS, TASKS>> = Box::new(Scheduler::NEW);
        library.set_turn(TURN);
        let mut this = Self {
            latest: 0,
            late: [0; CPUS],
            library,
            rules: Rules::new::<W>(CPUS, TASKS, TURN),
            jobs: Vec::new(),
            cores: [Core::default(); CPUS],
            random: Random::new(seed),
            now: 0,
            waits: Vec::new(),
            messages: 0,
            idle: [None; CPUS],
            idle_most: 0,
        };
        for (task, kind) in kinds.iter().enumerate() {
            let mut job = Job {
                kind: *kind,
                left: 0,
                got: 0,
                woken: None,
                last: None,
                moves: 0,
            };
            job.left = this.work(*kind);
            this.jobs.push(job);
            let start = |here: &At<'_, W, CPUS, TASKS>| {
                assert!(here.claim(task));
                here.start(task, on(task))
            };
            assert!(this.on(0, start).is_empty(), "nobody has halted yet");
            this.rules.start(task, on(task));
        }
        for cpu in 0..CPUS {
            this.look(cpu);
        }
        this
    }

    fn on<R>(&self, cpu: usize, work: impl FnOnce(&At<'_, W, CPUS, TASKS>) -> R) -> R {
        // SAFETY: one thread does everything, one call after the other, and the scheduler lies in a box.
        work(&unsafe { self.library.here(cpu) })
    }

    fn about(&mut self, time: Time) -> Time {
        time / 2 + self.random.below(time + 1)
    }

    fn work(&mut self, kind: Kind) -> Time {
        match kind {
            Kind::Steady => Time::MAX,
            Kind::Once(work) => work,
            Kind::Naps { work, .. } => self.about(work).max(1),
        }
    }

    fn call(&mut self, cpu: usize, calls: Calls) {
        let chosen = std::mem::take(&mut self.rules.chosen);
        for other in calls {
            assert!(chosen.contains(&other) || self.rules.cpus[other].noted);
            self.rules.cpus[other].noted = false;
            self.rules.cpus[other].called = true;
            self.cores[other].called.get_or_insert(self.now);
            self.messages += 1;
        }
        assert!(
            self.rules.nobody_is_forgotten().is_ok(),
            "CPU {cpu} at {}",
            self.now
        );
    }

    /// Asks what is next, and goes there.
    fn change(&mut self, cpu: usize, why: Why) {
        let next = self.on(cpu, |here| here.next(why, self.now));
        assert_eq!(
            next,
            self.rules.next(cpu, why, self.now),
            "CPU {cpu} at {}",
            self.now
        );
        // SAFETY: as in `on`.
        let evens_at = unsafe { self.library.evens_at(cpu) };
        let allowed = self.rules.evens_at(cpu, evens_at);
        assert_eq!(evens_at, allowed, "CPU {cpu} compares again");
        if next == Next::Same {
            return;
        }
        self.cores[cpu].runs = None;
        let calls = self.on(cpu, |here| here.left());
        self.rules.cpus[cpu].moved = 0;
        self.rules.left(cpu);
        self.call(cpu, calls);
        let Next::Run(task) = next else {
            return self.look(cpu);
        };
        self.cores[cpu].runs = Some((task, self.now));
        let job = &mut self.jobs[task];
        if let Some(woken) = job.woken.take() {
            self.waits.push(self.now - woken);
        }
        let last = job.last.replace(cpu);
        job.moves += usize::from(last.is_some_and(|last| last != cpu));
    }

    /// On the stack of the CPU, until there is a task or it halts.
    fn look(&mut self, cpu: usize) {
        loop {
            self.change(cpu, Why::Idle);
            if self.cores[cpu].runs.is_some() {
                return;
            }
            let halts = self.on(cpu, |here| here.about_to_halt());
            assert_eq!(halts, self.rules.nothing_for(cpu));
            if halts {
                self.rules.cpus[cpu].state = State::Halted;
                self.rules.cpus[cpu].noted = true;
                return;
            }
        }
    }

    /// When something happens on this CPU.
    fn time(&self, cpu: usize) -> Option<Time> {
        let core = &self.cores[cpu];
        let ends = (core.runs).map(|(task, since)| since.saturating_add(self.jobs[task].left));
        let due = self
            .on(cpu, |here| here.due())
            .map(|due| due + self.late[cpu]);
        [ends, due, core.called].into_iter().flatten().min()
    }

    fn until(&mut self, end: Time) {
        while let Some((time, cpu)) = (0..CPUS)
            .filter_map(|cpu| Some((self.time(cpu)?, cpu)))
            .min()
            .filter(|(time, _)| *time <= end)
        {
            self.goes_on_to(self.now.max(time));
            self.event(cpu);
        }
        self.goes_on_to(end);
        for cpu in 0..CPUS {
            self.account(cpu);
        }
    }

    fn goes_on_to(&mut self, time: Time) {
        for (cpu, since) in self.idle.iter_mut().enumerate() {
            let halted = self.rules.cpus[cpu].state == State::Halted;
            if time == self.now {
                continue;
            }
            if halted && self.rules.something_for(cpu) {
                let since = *since.get_or_insert(self.now);
                self.idle_most = self.idle_most.max(time - since);
            } else {
                *since = None;
            }
        }
        self.now = time;
    }

    fn account(&mut self, cpu: usize) {
        if let Some((task, since)) = &mut self.cores[cpu].runs {
            let job = &mut self.jobs[*task];
            let done = self.now - *since;
            job.got += done;
            if !matches!(job.kind, Kind::Steady) {
                job.left -= done;
            }
            *since = self.now;
        }
    }

    fn event(&mut self, cpu: usize) {
        self.account(cpu);
        self.late[cpu] = self.random.below(self.latest + 1);
        // A message that comes to a CPU that runs was on its way when it found something by itself.
        self.cores[cpu].called = None;
        self.rules.cpus[cpu].called = false;
        if self.rules.cpus[cpu].state == State::Halted {
            self.rules.cpus[cpu].state = State::Looks;
        }
        let timer = self.on(cpu, |here| here.timer(self.now));
        let (_, over) = self.rules.timer(cpu, self.now);
        assert_eq!(timer.over, over);
        self.call(cpu, timer.calls);
        let Some((task, _)) = self.cores[cpu].runs else {
            return self.look(cpu);
        };
        if self.jobs[task].left == 0 {
            let kind = self.jobs[task].kind;
            self.jobs[task].left = self.work(kind);
            let why = match kind {
                Kind::Naps { sleep, .. } => {
                    let until = self.now + self.about(sleep).max(1);
                    self.jobs[task].woken = Some(until);
                    Why::SleepsUntil(until)
                }
                _ => Why::Ends,
            };
            self.change(cpu, why);
        } else if timer.over {
            self.change(cpu, Why::GivesUp);
        }
    }

    fn moves(&self) -> usize {
        self.jobs.iter().map(|job| job.moves).sum()
    }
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
        TAKES: Option<Takes> = Some(Takes { which: Which::Newest, ..TAKES }),
    }
    TakingNext {
        TAKES: Option<Takes> = Some(Takes { from: From::Next, ..TAKES }),
    }
    TakingWhereWoken {
        TAKES: Option<Takes> = Some(TAKES),
        WOKEN: Woken = Woken::WhereItIsWoken,
    }
    TakingToHalted {
        TAKES: Option<Takes> = Some(TAKES),
        WOKEN: Woken = Woken::ToHalted,
    }
    EveningOutFrom2 {
        EVENS: Option<Evens> = Some(Evens { from: 2, ..EVENS }),
    }
    BothToHalted {
        TAKES: Option<Takes> = Some(TAKES),
        EVENS: Option<Evens> = Some(EVENS),
        WOKEN: Woken = Woken::ToHalted,
    }
    BothHalf {
        TAKES: Option<Takes> = Some(Takes { many: Many::Half, ..TAKES }),
        EVENS: Option<Evens> = Some(EVENS),
    }
}

/// Evening out, and so many turns between two looks.
struct Every<const TURNS: usize, const AROUND: usize, const AGAIN: bool>;

impl<const TURNS: usize, const AROUND: usize, const AGAIN: bool> Way
    for Every<TURNS, AROUND, AGAIN>
{
    const QUEUES: Queues = Queues::Each;
    const EVENS: Option<Evens> = Some(Evens {
        every: TURNS,
        around: AROUND,
        again: AGAIN,
        ..EVENS
    });
}

/// Tasks that never sleep, spread over the CPUs. What the one that got least and the one that got most
/// have, 1 = the same for all. And moves to another CPU in 100 turns. With timers that are late the mean
/// of 10 runs.
fn shares<W: Way, const CPUS: usize, const TASKS: usize>(turns: usize, latest: Time) -> String {
    let seeds = if latest > 0 { 10 } else { 1 };
    let fair = (CPUS * turns * TURN) as f64 / TASKS as f64;
    let (mut least, mut most, mut moves) = (0.0, 0.0, 0);
    for seed in 1..=seeds {
        let mut all =
            Simulation::<W, CPUS, TASKS>::new(&[Kind::Steady; TASKS], |task| task % CPUS, seed);
        all.latest = latest;
        all.until(turns * TURN);
        let got = all.jobs.iter().map(|job| job.got);
        let sum: Time = got.clone().sum();
        assert_eq!(sum, CPUS * turns * TURN, "no CPU has nothing to do");
        least += got.clone().min().unwrap() as f64 / fair;
        most += got.max().unwrap() as f64 / fair;
        moves += all.moves();
    }
    let mean = |sum: f64| sum / seeds as f64;
    format!(
        "{:.2} to {:.2}, {:.0}",
        mean(least),
        mean(most),
        mean(moves as f64) * 100.0 / turns as f64
    )
}

/// Tasks of different length, all started on CPU 0. Time until all have ended, 1 = no order can be faster.
struct Uneven {
    time: f64,
    worst: f64,
    moves: f64,
    again: f64,
    /// The longest time of all sets in which a CPU had halted and a task was ready that it could run.
    idle: Time,
}

fn uneven<W: Way, const CPUS: usize>() -> Uneven {
    const TASKS: usize = 64;
    const SEEDS: u64 = 50;
    let mut sum = Uneven {
        time: 0.0,
        worst: 0.0,
        moves: 0.0,
        again: 0.0,
        idle: 0,
    };
    for seed in 1..=SEEDS {
        let mut random = Random::new(seed);
        // Most are short: 1/16 of a turn to 32 turns, each doubling as often as the others.
        let mut length = || {
            let power = (TURN / 16) << random.below(9);
            power + random.below(power)
        };
        let kinds: [Kind; TASKS] = std::array::from_fn(|_| Kind::Once(length()));
        let works = kinds.iter().map(|kind| match kind {
            Kind::Once(work) => *work,
            _ => 0,
        });
        let best =
            (works.clone().sum::<Time>() as f64 / CPUS as f64).max(works.max().unwrap() as f64);
        let mut all = Simulation::<W, CPUS, TASKS>::new(&kinds, |_| 0, seed);
        let mut end = 0;
        while let Some(time) = (0..CPUS)
            .filter(|cpu| all.cores[*cpu].runs.is_some() || all.cores[*cpu].called.is_some())
            .filter_map(|cpu| all.time(cpu))
            .min()
        {
            // The timers of CPUs that have halted come too.
            all.until(time);
            end = time;
        }
        assert!(all.jobs.iter().all(|job| job.got > 0), "all have run");
        let ratio = end as f64 / best;
        assert!(ratio > 0.999, "nothing is better than the best");
        sum.time += ratio / SEEDS as f64;
        sum.worst = sum.worst.max(ratio);
        sum.moves += all.rules.moves as f64 / SEEDS as f64;
        sum.again += all.rules.moves_again as f64 / SEEDS as f64;
        sum.idle = sum.idle.max(all.idle_most);
    }
    sum
}

/// 8 CPUs, tasks that never sleep and 16 that work 1/20 of a turn and sleep for a whole one. How long
/// those wait from the end of their sleep until they run, in turns, and how much the others get. And the
/// longest time in which a CPU had halted and a task was ready that it could run, and messages for 100
/// wakeups.
fn sleepers<W: Way>(steady: usize) -> String {
    const CPUS: usize = 8;
    let naps = Kind::Naps {
        work: TURN / 20,
        sleep: TURN,
    };
    let kinds: Vec<Kind> = (0..steady + 16)
        .map(|task| if task < steady { Kind::Steady } else { naps })
        .collect();
    let turns = 1000;
    let mut all = Simulation::<W, CPUS, 32>::new(&kinds, |task| task % CPUS, 1);
    all.until(turns * TURN);
    let mut waits = all.waits.clone();
    waits.sort_unstable();
    let turn = TURN as f64;
    let mean = waits.iter().sum::<Time>() as f64 / waits.len() as f64 / turn;
    let of_100 = |part: usize| waits[(waits.len() - 1) * part / 100] as f64 / turn;
    let got = all.jobs[..steady]
        .iter()
        .map(|job| job.got as f64 / (turns * TURN) as f64);
    format!(
        "{mean:.2} | {:.2} | {:.2} | {:.2} to {:.2} | {:.0} | {:.2} | {:.0}",
        of_100(99),
        of_100(100),
        got.clone().fold(f64::MAX, f64::min),
        got.fold(0.0, f64::max),
        all.moves() as f64 * 100.0 / turns as f64,
        all.idle_most as f64 / turn,
        all.messages as f64 * 100.0 / waits.len() as f64
    )
}

fn main() -> ExitCode {
    println!("Shares: the least and the most that a task got, 1 = equal; moves in 100 turns\n");
    println!(
        "| Way | 3 on 2, 100 turns | 3 on 2, 1000 turns | 9 on 8, 100 turns | 9 on 8, 1000 turns |"
    );
    println!("|---|---|---|---|---|");
    macro_rules! shares {
        ($($name:literal $way:ty),* $(,)?) => {
            $(println!(
                "| {} | {} | {} | {} | {} |",
                $name,
                shares::<$way, 2, 3>(100, 0),
                shares::<$way, 2, 3>(1000, 0),
                shares::<$way, 8, 9>(100, 0),
                shares::<$way, 8, 9>(1000, 0),
            );)*
        };
    }
    shares! {
        "one queue" OneQueue,
        "fixed" Fixed,
        "taking" Taking,
        "evening out, every 4 turns" EveningOut,
        "the same, from 2 more" EveningOutFrom2,
        "both" Both,
    }

    println!(
        "\nEvening out with so many turns between two looks, 1000 turns. 2 to 6: by chance, for each CPU"
    );
    println!(
        "and after each look anew. Again: a task that came from another queue and has not run since may be"
    );
    println!(
        "taken again. Late: each timer comes late, by a random time up to 1/20 of a turn, mean of 10 runs."
    );
    println!("Otherwise all turns end at the same moment. The least");
    println!("and the most that a task got, 1 = equal; moves in 100 turns\n");
    println!("| Turns | 3 on 2 | 5 on 2 | 7 on 2 | 9 on 8 | 17 on 8 |");
    println!("|---|---|---|---|---|---|");
    macro_rules! every {
        ($again:literal, $late:expr, $($turns:literal $around:literal)*) => {
            $(println!(
                "| {}{}{} | {} | {} | {} | {} | {} |",
                if $around == 0 {
                    format!("{}", $turns)
                } else {
                    format!("{} to {}", $turns - $around, $turns + $around)
                },
                if $again { ", again" } else { "" },
                if $late > 0 { ", late" } else { "" },
                shares::<Every<$turns, $around, $again>, 2, 3>(1000, $late),
                shares::<Every<$turns, $around, $again>, 2, 5>(1000, $late),
                shares::<Every<$turns, $around, $again>, 2, 7>(1000, $late),
                shares::<Every<$turns, $around, $again>, 8, 9>(1000, $late),
                shares::<Every<$turns, $around, $again>, 8, 17>(1000, $late),
            );)*
        };
    }
    every!(false, 0, 1 0 2 0 3 0 4 0 4 2 5 0 6 0 7 0 8 0);
    every!(true, 0, 1 0 2 0 3 0 4 0 4 2 5 0 6 0 7 0 8 0);
    every!(false, TURN / 20, 1 0 2 0 3 0 4 0 4 2 5 0 6 0 7 0 8 0);

    println!(
        "\n64 tasks of 1/16 to 32 turns, all started on one CPU, mean of 50 sets. Time until all have"
    );
    println!(
        "ended, 1 = no order can be faster: all work shared equally, or the longest task. The worst set;"
    );
    println!(
        "moves from queue to queue; moves of a task that had not run since the last one; idle: the most"
    );
    println!("turns in which a CPU had halted and a task was ready that it could run\n");
    println!(
        "| Way | 2 CPUs | worst | moves | again | idle | 8 CPUs | worst | moves | again | idle |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|");
    macro_rules! uneven {
        ($($name:literal $way:ty),* $(,)?) => {
            $(
                let (two, eight) = (uneven::<$way, 2>(), uneven::<$way, 8>());
                let of = |all: &Uneven| {
                    let idle = all.idle as f64 / TURN as f64;
                    format!(
                        "{:.2} | {:.2} | {:.0} | {:.1} | {idle:.2}",
                        all.time, all.worst, all.moves, all.again
                    )
                };
                println!("| {} | {} | {} |", $name, of(&two), of(&eight));
            )*
        };
    }
    uneven! {
        "one queue" OneQueue,
        "fixed" Fixed,
        "taking" Taking,
        "taking, half" TakingHalf,
        "taking, newest" TakingNewest,
        "taking, from the next" TakingNext,
        "evening out" EveningOut,
        "evening out, from 2" EveningOutFrom2,
        "both" Both,
        "both, half" BothHalf,
    }

    for steady in [4, 8, 16] {
        println!(
            "\n8 CPUs, {steady} tasks that never sleep, 16 that work 1/20 of a turn and sleep one turn."
        );
        println!(
            "Turns from the end of the sleep until it runs; CPUs that the others got; moves in 100 turns;"
        );
        println!("idle as above; messages for 100 wakeups\n");
        println!("| Way | mean | 99 of 100 | longest | the others | moves | idle | messages |");
        println!("|---|---|---|---|---|---|---|---|");
        macro_rules! sleepers {
            ($($name:literal $way:ty),* $(,)?) => {
                $(println!("| {} | {} |", $name, sleepers::<$way>(steady));)*
            };
        }
        sleepers! {
            "one queue" OneQueue,
            "fixed" Fixed,
            "taking" Taking,
            "taking, where it is woken" TakingWhereWoken,
            "taking, to one that has halted" TakingToHalted,
            "evening out" EveningOut,
            "both" Both,
            "both, to one that has halted" BothToHalted,
        }
    }
    ExitCode::SUCCESS
}
