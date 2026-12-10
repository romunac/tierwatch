//! `tierwatch` command-line tool.
//!
//! Each subcommand is one step of the pipeline and reads and writes plain
//! files. Steps that later milestones build report which milestone that is.

mod targets;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// Exit code for wrong usage, following the BSD `sysexits.h` convention
/// that many CLIs use (`EX_USAGE`).
const EXIT_USAGE: u8 = 64;

/// Exit code for a subcommand that exists in the plan but is not built yet.
const EXIT_NOT_BUILT: u8 = 2;

/// Track which Rust targets work and which crates still build on older compilers
#[derive(Debug, Parser)]
#[command(name = "tierwatch", version)]
struct Cli {
    #[command(subcommand)]
    step: Step,
}

/// The pipeline steps.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
enum Step {
    /// Write targets.json from rustc's target metadata
    Targets(targets::TargetsArgs),
    /// Run one cargo check of one crate for one target and toolchain
    Probe,
    /// Combine per-job result files into one dated results file
    Merge,
    /// Render the static site from the results
    Site,
}

/// Prints a parse error, or the help or version text that clap also
/// delivers as an error, and picks the exit code.
fn report_parse_error(error: &clap::Error) -> ExitCode {
    // If the terminal itself is gone there is nowhere left to report that.
    let _ = error.print();
    // clap sends real errors to stderr and `--help`/`--version` to stdout.
    if error.use_stderr() {
        ExitCode::from(EXIT_USAGE)
    } else {
        ExitCode::SUCCESS
    }
}

fn not_built(milestone: &str) -> ExitCode {
    eprintln!("tierwatch: this step is not built yet; it arrives in milestone {milestone}");
    ExitCode::from(EXIT_NOT_BUILT)
}

fn finish(result: anyhow::Result<String>) -> ExitCode {
    match result {
        Ok(summary) => {
            println!("{summary}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            // `{:#}` prints anyhow's whole chain of context on one line.
            eprintln!("tierwatch: error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    match Cli::try_parse() {
        Err(error) => report_parse_error(&error),
        Ok(cli) => match cli.step {
            Step::Targets(args) => finish(targets::run(&args)),
            Step::Probe => not_built("M2 (one build check)"),
            Step::Merge => not_built("M3 (the matrix)"),
            Step::Site => not_built("M4 (the site)"),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use clap::CommandFactory;

    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("tierwatch").chain(args.iter().copied()))
    }

    #[test]
    fn command_definition_is_consistent() {
        // clap's own checks for clashing names, flags and defaults.
        Cli::command().debug_assert();
    }

    #[test]
    fn targets_uses_default_paths() {
        let cli = parse(&["targets"]).unwrap();
        assert_eq!(
            cli.step,
            Step::Targets(targets::TargetsArgs {
                config: PathBuf::from("config"),
                out: PathBuf::from("targets.json"),
                from: None,
            })
        );
    }

    #[test]
    fn targets_accepts_its_options() {
        let cli = parse(&[
            "targets", "--config", "cfg", "--out", "out.json", "--from", "saved",
        ])
        .unwrap();
        assert_eq!(
            cli.step,
            Step::Targets(targets::TargetsArgs {
                config: PathBuf::from("cfg"),
                out: PathBuf::from("out.json"),
                from: Some(PathBuf::from("saved")),
            })
        );
    }

    #[test]
    fn later_steps_parse() {
        for (name, step) in [
            ("probe", Step::Probe),
            ("merge", Step::Merge),
            ("site", Step::Site),
        ] {
            assert_eq!(parse(&[name]).unwrap().step, step);
        }
    }

    #[test]
    fn help_and_version_are_not_usage_errors() {
        for args in [&["--help"][..], &["-h"], &["help"], &["--version"], &["-V"]] {
            let error = parse(args).unwrap_err();
            assert!(!error.use_stderr(), "{args:?}");
        }
    }

    #[test]
    fn missing_or_unknown_commands_are_usage_errors() {
        for args in [&[][..], &["build"], &["targets", "--bogus"]] {
            let error = parse(args).unwrap_err();
            assert!(error.use_stderr(), "{args:?}");
        }
    }
}
