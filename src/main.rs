mod config;
mod filter;
mod init;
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
    /// Set up the current directory, which must be empty, with the logsaw layout and the
    /// helpers that run Codex as the security analyst
    Init {
        /// Also run in a directory that is not empty, such as an existing logsaw directory. This
        /// overwrites the Codex helpers and keeps every other file
        #[arg(long)]
        force: bool,
    },
    /// Write the log events that no expected filter matches, and a summary, to output/output.txt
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
        Command::Init { force } => {
            init::init(&config_dir, force)?;
            println!("Initialized {}", config_dir.display());
            println!("Add a log source to sources/ and then run: just run_with_codex");
        }
        Command::Run => println!("{}", run::run(&config_dir)?),
    }
    Ok(())
}
