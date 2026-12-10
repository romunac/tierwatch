//! `tierwatch` command-line tool.
//!
//! Milestone M0 only sets up the command surface. Each subcommand reports
//! which milestone will build it, so the tool already runs end to end in CI.
//! Argument parsing is hand-written for now; a crate such as clap can replace
//! it once the subcommands take real options (milestone M1).

use std::process::ExitCode;

/// Exit code for wrong usage, following the BSD `sysexits.h` convention
/// that many CLIs use (`EX_USAGE`).
const EXIT_USAGE: u8 = 64;

/// Exit code for a subcommand that exists in the plan but is not built yet.
const EXIT_NOT_BUILT: u8 = 2;

const USAGE: &str = "\
tierwatch: track which Rust targets work and which crates still build on older compilers

Usage: tierwatch <COMMAND>

Commands:
  targets   Write targets.json from rustc's target metadata
  probe     Run one cargo check of one crate for one target and toolchain
  merge     Combine per-job result files into one dated results file
  site      Render the static site from the results
  help      Print this message

Options:
  -h, --help     Print this message
  -V, --version  Print the version
";

/// The planned pipeline steps. Each one reads and writes plain files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Targets,
    Probe,
    Merge,
    Site,
}

impl Step {
    /// The milestone in the plan that builds this step.
    fn milestone(self) -> &'static str {
        match self {
            Step::Targets => "M1 (target catalog)",
            Step::Probe => "M2 (one build check)",
            Step::Merge => "M3 (the matrix)",
            Step::Site => "M4 (the site)",
        }
    }
}

/// What the user asked for on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Help,
    Version,
    Run(Step),
}

/// Why the command line could not be understood.
#[derive(Debug, Clone, PartialEq, Eq)]
enum UsageError {
    MissingCommand,
    UnknownCommand(String),
}

impl std::fmt::Display for UsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UsageError::MissingCommand => write!(f, "no command given"),
            UsageError::UnknownCommand(name) => write!(f, "unknown command `{name}`"),
        }
    }
}

/// Turns the arguments after the program name into a [`Command`].
///
/// Only the first argument is read for now; later milestones add options.
/// Taking an iterator rather than reading `std::env::args()` directly keeps
/// this function pure, so the tests can call it with plain strings.
fn parse_command<I, S>(args: I) -> Result<Command, UsageError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut args = args.into_iter();
    let Some(first) = args.next() else {
        return Err(UsageError::MissingCommand);
    };
    match first.as_ref() {
        "help" | "-h" | "--help" => Ok(Command::Help),
        "-V" | "--version" => Ok(Command::Version),
        "targets" => Ok(Command::Run(Step::Targets)),
        "probe" => Ok(Command::Run(Step::Probe)),
        "merge" => Ok(Command::Run(Step::Merge)),
        "site" => Ok(Command::Run(Step::Site)),
        other => Err(UsageError::UnknownCommand(other.to_owned())),
    }
}

fn main() -> ExitCode {
    // `skip(1)` drops the program name, which is always the first argument.
    match parse_command(std::env::args().skip(1)) {
        Ok(Command::Help) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Command::Version) => {
            // `env!` reads a variable at compile time; Cargo sets this one
            // from the `version` field in Cargo.toml.
            println!("tierwatch {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Ok(Command::Run(step)) => {
            eprintln!(
                "tierwatch: this step is not built yet; it arrives in milestone {}",
                step.milestone()
            );
            ExitCode::from(EXIT_NOT_BUILT)
        }
        Err(error) => {
            eprintln!("tierwatch: {error}\n\n{USAGE}");
            ExitCode::from(EXIT_USAGE)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_step_parses() {
        let cases = [
            ("targets", Step::Targets),
            ("probe", Step::Probe),
            ("merge", Step::Merge),
            ("site", Step::Site),
        ];
        for (arg, step) in cases {
            assert_eq!(parse_command([arg]), Ok(Command::Run(step)));
        }
    }

    #[test]
    fn help_and_version_flags_parse() {
        for arg in ["help", "-h", "--help"] {
            assert_eq!(parse_command([arg]), Ok(Command::Help));
        }
        for arg in ["-V", "--version"] {
            assert_eq!(parse_command([arg]), Ok(Command::Version));
        }
    }

    #[test]
    fn empty_command_line_is_an_error() {
        let no_args: [&str; 0] = [];
        assert_eq!(parse_command(no_args), Err(UsageError::MissingCommand));
    }

    #[test]
    fn unknown_command_is_an_error() {
        assert_eq!(
            parse_command(["build"]),
            Err(UsageError::UnknownCommand("build".into()))
        );
    }

    #[test]
    fn usage_lists_every_step() {
        for name in ["targets", "probe", "merge", "site"] {
            assert!(USAGE.contains(name), "usage text is missing `{name}`");
        }
    }
}
