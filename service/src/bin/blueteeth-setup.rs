//! `blueteeth-setup`: joins a cluster, opens phone access and shows sign-in
//! codes from a terminal, for a server without a desktop
//! ([`blueteeth::setup`], docs/headless.md).
//!
//! Exits 0 when done, 1 when it couldn't, 2 for a command it doesn't know.

use std::process::ExitCode;

use blueteeth::setup::{parse, run, Command, Service, USAGE};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = parse(&args) else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    let done = if command == Command::Help {
        Ok(USAGE.to_owned())
    } else {
        Service::find().and_then(|service| run(&command, &service))
    };
    match done {
        Ok(said) => {
            print!("{said}");
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("blueteeth-setup: {why}");
            ExitCode::FAILURE
        }
    }
}
