mod config;
mod filter;
mod run;
mod source;

use std::env;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write the log events that no expected filter matches, and a summary, to output.txt
    Run,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match execute(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn execute(command: Command) -> Result<()> {
    // The configuration lives in the directory that logsaw is invoked from
    let config_dir = env::current_dir().context("failed to determine the current directory")?;
    match command {
        Command::Run => println!("{}", run::run(&config_dir)?),
    }
    Ok(())
}
