//! `tierwatch` command-line tool.
//!
//! Each subcommand but `lockfile` and `toolchains` is one step of the
//! pipeline and reads and writes plain files. `lockfile` reads the
//! pipeline's published results for a user's own project; `toolchains`
//! checks the configured compiler list against the release schedule.

mod files;
mod lockfile;
mod matrix;
mod merge;
mod probe;
mod project_toolchain;
mod site;
mod targets;
mod toolchains;
mod versions;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// Exit code for wrong usage, following the BSD `sysexits.h` convention
/// that many CLIs use (`EX_USAGE`).
const EXIT_USAGE: u8 = 64;

/// Examples shown after the top-level help.
const EXAMPLES: &str = "\
Examples:
  Check the crates in your project's Cargo.lock against the newest weekly results:
    tierwatch lockfile --toolchain 1.88 --target thumbv7em-none-eabihf

  Run one build check yourself:
    tierwatch probe heapless --target thumbv7em-none-eabihf --toolchain 1.88

Results: https://romunac.github.io/tierwatch/";

/// Track which Rust targets work and which crates still build on older compilers
#[derive(Debug, Parser)]
#[command(name = "tierwatch", version, after_help = EXAMPLES)]
struct Cli {
    #[command(subcommand)]
    step: Step,
}

/// The subcommands: first the two for checking a project or a crate, then
/// the pipeline steps in the order the weekly run takes them.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
enum Step {
    /// Show what the weekly results say about the crates in a Cargo.lock
    Lockfile(lockfile::LockfileArgs),
    /// Run one cargo check of one crate for one target and toolchain
    Probe(probe::ProbeArgs),
    /// Write targets.json from rustc's target metadata
    Targets(targets::TargetsArgs),
    /// Pin the crate versions that a weekly run checks
    Versions(versions::VersionsArgs),
    /// Check every pinned crate on one toolchain for many targets
    Matrix(matrix::MatrixArgs),
    /// Combine per-job result files into one dated results file
    Merge(merge::MergeArgs),
    /// Render the static site from one results file and the target catalog
    Site(site::SiteArgs),
    /// Check that toolchains.toml lists the stable toolchains due today
    Toolchains(toolchains::ToolchainsArgs),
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

/// Like [`finish`], but `--deny-failures` turns a failing locked crate into
/// its own exit status.
fn finish_lockfile(args: &lockfile::LockfileArgs) -> ExitCode {
    match lockfile::run(args) {
        Ok(report) => {
            println!("{}", report.text);
            if args.deny_failures && report.locked_version_fails {
                ExitCode::from(lockfile::EXIT_FAILURES)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => finish(Err(error)),
    }
}

/// Like [`finish`], but `--check` turns a stale list into its own exit
/// status.
fn finish_toolchains(args: &toolchains::ToolchainsArgs) -> ExitCode {
    match toolchains::run(args) {
        Ok(report) => {
            println!("{}", report.text);
            if args.check && report.stale {
                ExitCode::from(toolchains::EXIT_STALE)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => finish(Err(error)),
    }
}

fn main() -> ExitCode {
    match Cli::try_parse() {
        Err(error) => report_parse_error(&error),
        Ok(cli) => match cli.step {
            Step::Targets(args) => finish(targets::run(&args)),
            Step::Probe(args) => finish(probe::run(&args)),
            Step::Versions(args) => finish(versions::run(&args)),
            Step::Matrix(args) => finish(matrix::run(&args)),
            Step::Merge(args) => finish(merge::run(&args)),
            Step::Site(args) => finish(site::run(&args)),
            Step::Lockfile(args) => finish_lockfile(&args),
            Step::Toolchains(args) => finish_toolchains(&args),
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
    fn help_lists_the_project_check_first_and_gives_examples() {
        let help = Cli::command().render_help().to_string();
        let commands = help.find("Commands:").unwrap();
        assert!(
            help[commands..]
                .trim_start_matches("Commands:")
                .trim_start()
                .starts_with("lockfile")
        );
        assert!(help.contains("Examples:\n"));
        assert!(help.contains("tierwatch lockfile --toolchain 1.88"));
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
    fn site_uses_default_paths() {
        assert_eq!(
            parse(&["site"]).unwrap().step,
            Step::Site(site::SiteArgs {
                results: PathBuf::from("results"),
                previous: None,
                targets: PathBuf::from("targets.json"),
                out: PathBuf::from("site"),
                base_url: None,
                step_summary: None,
            })
        );
    }

    #[test]
    fn matrix_steps_use_default_paths() {
        let Step::Versions(versions) = parse(&["versions"]).unwrap().step else {
            panic!("versions did not parse");
        };
        assert_eq!(versions.out, PathBuf::from("versions.json"));

        let Step::Matrix(matrix) = parse(&["matrix", "--toolchain", "1.88", "--out", "j.json"])
            .unwrap()
            .step
        else {
            panic!("matrix did not parse");
        };
        assert!(matrix.targets.is_empty() && matrix.crates.is_empty());
        assert_eq!(matrix.versions, PathBuf::from("versions.json"));

        let Step::Merge(merge) = parse(&["merge"]).unwrap().step else {
            panic!("merge did not parse");
        };
        assert_eq!(merge.jobs, PathBuf::from("jobs"));
        assert_eq!(merge.out_dir, PathBuf::from("results"));
        assert_eq!(merge.date, None);
    }

    #[test]
    fn matrix_steps_reject_bad_values() {
        for args in [
            &["matrix", "--toolchain", "1.88"][..],
            &["matrix", "--toolchain", "1.77", "--out", "j.json"],
            &[
                "matrix",
                "--toolchain",
                "1.88",
                "--out",
                "j",
                "--target",
                "x",
            ],
            &[
                "matrix",
                "--toolchain",
                "1.88",
                "--out",
                "j",
                "--crate",
                "../x",
            ],
            &["merge", "--date", "2026-13-01"],
        ] {
            let error = parse(args).unwrap_err();
            assert!(error.use_stderr(), "{args:?}");
        }
    }

    #[test]
    fn probe_parses_the_milestone_example() {
        let cli = parse(&[
            "probe",
            "heapless",
            "--target",
            "thumbv7em-none-eabihf",
            "--toolchain",
            "1.78",
            "--mode",
            "msrv-aware",
        ])
        .unwrap();
        let Step::Probe(args) = cli.step else {
            panic!("parsed as {:?}", cli.step);
        };
        assert_eq!(args.crate_name.as_str(), "heapless");
        assert_eq!(args.target.as_str(), "thumbv7em-none-eabihf");
        assert_eq!(args.toolchain.to_string(), "1.78");
        assert_eq!(args.mode, probe::ModeArg::MsrvAware);
        assert_eq!(args.crate_version, None);
        assert_eq!(args.timeout, 600);
    }

    #[test]
    fn probe_rejects_bad_values() {
        for args in [
            &[
                "probe",
                "heapless",
                "--target",
                "thumbv7em-none-eabihf",
                "--toolchain",
                "1.77",
            ][..],
            &[
                "probe",
                "heapless",
                "--target",
                "thumbv7em",
                "--toolchain",
                "1.78",
            ],
            &[
                "probe",
                "../x",
                "--target",
                "thumbv7em-none-eabihf",
                "--toolchain",
                "1.78",
            ],
            &[
                "probe",
                "heapless",
                "--target",
                "thumbv7em-none-eabihf",
                "--toolchain",
                "1.78",
                "--mode",
                "oldest",
            ],
            &[
                "probe",
                "heapless",
                "--target",
                "thumbv7em-none-eabihf",
                "--toolchain",
                "1.78",
                "--timeout",
                "0",
            ],
            &["probe", "heapless", "--toolchain", "1.78"],
        ] {
            let error = parse(args).unwrap_err();
            assert!(error.use_stderr(), "{args:?}");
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
