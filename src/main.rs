mod config;
mod filter;
mod help;
mod init;
mod parallel;
mod run;
mod source;
mod state;

use std::env;
use std::io::{self, IsTerminal, Write};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;

use anyhow::{Context, Result};
use clap::{CommandFactory, Parser, Subcommand};

#[derive(Parser)]
#[command(version, about, disable_help_subcommand = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Set up the current directory, which must be empty, with the logsaw layout and the
    /// helpers that run Codex as the security analyst. If Codex is installed, offer to have it
    /// propose log sources
    Init {
        /// Also run in a directory that is not empty, such as an existing logsaw directory. This
        /// overwrites the Codex helpers and keeps every other file
        #[arg(long)]
        force: bool,
    },
    /// Write the log events that no expected filter matches, and a summary, to output/output.txt.
    /// Each source is read from the position that it was marked up to
    Run {
        /// Number of threads that match events against the expected filters. The default is half
        /// the number of CPUs
        #[arg(long, default_value_t = default_parallelism())]
        parallelism: NonZeroUsize,
    },
    /// Mark the events that the last run read as reviewed, so that later runs start after them
    Mark {
        /// Only mark these sources
        sources: Vec<String>,
        /// Mark the one named source up to this position, instead of where the last run ended
        #[arg(long)]
        position: Option<String>,
    },
    /// Print this help, or the guide to a topic: the formats of filters, sources and the output
    Help {
        #[arg(value_enum)]
        topic: Option<help::Topic>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match execute(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // An error can quote a file that Codex wrote, such as a filter that does not parse
            let message = format!("{err:#}");
            let lines: Vec<_> = message.lines().map(run::sanitize).collect();
            eprintln!("Error: {}", lines.join("\n"));
            ExitCode::FAILURE
        }
    }
}

fn execute(command: Command) -> Result<()> {
    match command {
        Command::Init { force } => {
            let config_dir = config_dir()?;
            init::init(&config_dir, force)?;
            println!("Initialized {}", config_dir.display());
            // Only offered interactively, since every proposal needs the user's review
            let codex = init::find_codex().filter(|_| io::stdin().is_terminal());
            let added = match codex {
                Some(codex) => init::offer_source_discovery(
                    &codex,
                    &config_dir,
                    &mut io::stdin().lock(),
                    &mut io::stdout(),
                )?,
                None => 0,
            };
            if added == 0 {
                println!("Add a log source to sources/ and then run: just run_with_codex");
            } else {
                println!("Review sources/ and then run: just run_with_codex");
            }
        }
        Command::Run { parallelism } => println!("{}", run::run(&config_dir()?, parallelism)?),
        Command::Mark { sources, position } => {
            let marked = state::mark(&config_dir()?, &sources, position.as_deref())?;
            println!("Marked as reviewed: {}", marked.join(", "));
        }
        Command::Help { topic } => {
            let text = match topic {
                Some(topic) => topic.text().to_owned(),
                None => format!(
                    "logsaw {}\n\n{}\n{}",
                    env!("CARGO_PKG_VERSION"),
                    Cli::command().render_long_help(),
                    help::topics()
                ),
            };
            match io::stdout().lock().write_all(text.as_bytes()) {
                // The reader has seen enough, as with `logsaw help | head`
                Err(err) if err.kind() == io::ErrorKind::BrokenPipe => {}
                result => result.context("failed to print the help")?,
            }
        }
    }
    Ok(())
}

fn default_parallelism() -> NonZeroUsize {
    let cpus = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    NonZeroUsize::new(cpus / 2).unwrap_or(NonZeroUsize::MIN)
}

/// The configuration lives in the directory that logsaw is invoked from.
fn config_dir() -> Result<PathBuf> {
    env::current_dir().context("failed to determine the current directory")
}
