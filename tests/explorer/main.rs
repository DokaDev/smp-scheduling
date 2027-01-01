// SPDX-License-Identifier: GPL-2.0-or-later
//! Runs the library through all orders of steps, with two kinds of memory. The search and the memories
//! are those of smp-locks, the cases are here.
//!
//! Without arguments all that takes seconds. `list` names everything, a name or its beginning runs
//! that alone, and what takes long only its whole name. `long` runs all that takes long. `replay <case> <memory> <moves> [<place>
//! <order>]` shows one order of steps, as a failure prints it.

#[path = "../../smp-locks/tests/explorer/axioms.rs"]
mod axioms;
mod cases;
#[path = "../../smp-locks/tests/explorer/flows.rs"]
#[allow(dead_code)]
mod flows;
#[path = "../../smp-locks/tests/explorer/hash.rs"]
mod hash;
#[path = "../../smp-locks/tests/explorer/jobs.rs"]
#[allow(dead_code)]
mod jobs;
mod machine;
#[path = "../../smp-locks/tests/explorer/model.rs"]
mod model;
#[path = "../../smp-locks/tests/explorer/queues.rs"]
mod queues;
#[path = "../../smp-locks/tests/explorer/search.rs"]
mod search;
#[path = "../../smp-locks/tests/explorer/single.rs"]
mod single;
#[path = "../../smp-locks/tests/explorer/small.rs"]
mod small;
#[path = "../../smp-locks/tests/explorer/stacks.rs"]
mod stacks;
#[path = "../../smp-locks/tests/explorer/table.rs"]
mod table;
#[path = "../../smp-locks/tests/explorer/views.rs"]
mod views;

use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let good = match words[..] {
        ["list"] => {
            for job in jobs::all() {
                println!("{}{}", job.name, if job.long { "  (long)" } else { "" });
            }
            true
        }
        ["long"] => {
            let mut jobs = jobs::all();
            jobs.retain(|job| job.long);
            let names: Vec<&str> = jobs.iter().map(|job| job.name.as_str()).collect();
            jobs::run(&names)
        }
        ["replay", case, memory, moves, ref weaker @ ..] => {
            jobs::replay(case, memory, moves, weaker)
        }
        ref names => jobs::run(names),
    };
    if good {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
