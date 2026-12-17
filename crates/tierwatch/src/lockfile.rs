//! `tierwatch lockfile`: what the weekly results say about the crates in a
//! project's `Cargo.lock`, for one compiler and the project's targets.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use tierwatch_core::lock_report::{DependencyReport, LockedPackage, report};
use tierwatch_core::matrix::{RESULTS_FORMAT, ResultsFile};
use tierwatch_core::timestamp::days_from_iso_date;

use crate::files::{read_file, read_json, read_toml};
use crate::probe::{WorkDir, curl_get, unix_now};
use crate::project_toolchain;

/// Where the published site keeps the newest results file.
pub const LATEST_RESULTS_URL: &str = "https://romunac.github.io/tierwatch/data/latest.json";

/// Options for `tierwatch lockfile`.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct LockfileArgs {
    /// The project's lockfile
    #[arg(long, value_name = "FILE", default_value = "Cargo.lock")]
    pub lockfile: PathBuf,

    /// The compiler the project is pinned on, such as 1.88; it must be one
    /// the results checked [default: the channel in rust-toolchain.toml
    /// next to the lockfile, or else the rust-version in its Cargo.toml]
    #[arg(long, value_name = "VERSION")]
    pub toolchain: Option<String>,

    /// A target the project builds for; repeat for more [default: the
    /// targets in rust-toolchain.toml next to the lockfile that the results
    /// checked, or else every target the results checked]
    #[arg(long = "target", value_name = "TRIPLE")]
    pub targets: Vec<String>,

    /// A results file, or an https:// address of one
    #[arg(long, value_name = "FILE_OR_URL", default_value = LATEST_RESULTS_URL)]
    pub results: String,

    /// Exit with status 2 if a crate at the locked version fails on one of
    /// the targets, for use in CI
    #[arg(long)]
    pub deny_failures: bool,

    /// Print the report as JSON instead of text
    #[arg(long)]
    pub json: bool,
}

/// The report as `--json` prints it.
#[derive(Serialize)]
struct JsonReport<'a> {
    /// Date of the weekly run the results come from.
    results_date: &'a str,
    /// The toolchain as given.
    toolchain: &'a str,
    /// The targets the report covers.
    targets: &'a [String],
    /// How many crates.io packages the lockfile has.
    crates_io_packages: usize,
    /// One entry per locked package that tierwatch checks.
    dependencies: &'a [DependencyReport],
}

/// Exit status of `tierwatch lockfile --deny-failures` when a locked crate
/// fails.
pub const EXIT_FAILURES: u8 = 2;

/// The report as text, and whether a crate at its locked version fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockfileReport {
    /// What to print.
    pub text: String,
    /// True when a crate that tierwatch checked at the locked version fails
    /// on one of the targets.
    pub locked_version_fails: bool,
}

/// `Cargo.lock` as far as tierwatch needs it.
#[derive(Deserialize)]
struct Lockfile {
    #[serde(default)]
    package: Vec<RawPackage>,
}

#[derive(Deserialize)]
struct RawPackage {
    name: String,
    version: String,
    #[serde(default)]
    source: Option<String>,
}

/// True for a package that comes from crates.io, through the git or the
/// sparse index. Workspace members, path and git dependencies can share a
/// name with a crates.io crate without being it.
fn from_crates_io(source: Option<&str>) -> bool {
    matches!(
        source,
        Some(
            "registry+https://github.com/rust-lang/crates.io-index"
                | "sparse+https://index.crates.io/"
        )
    )
}

/// Builds the report.
///
/// # Errors
///
/// Fails if the lockfile or the results cannot be read, or if the results
/// do not cover the toolchain or a target.
pub fn run(args: &LockfileArgs) -> anyhow::Result<LockfileReport> {
    if !args.lockfile.exists() {
        anyhow::bail!(
            "{} does not exist; run tierwatch in your project's directory or pass \
             --lockfile PATH, and run `cargo generate-lockfile` first if the project has no \
             lockfile yet",
            args.lockfile.display()
        );
    }
    let lockfile: Lockfile = read_toml(&args.lockfile)?;
    let toolchain = if let Some(toolchain) = &args.toolchain {
        toolchain.clone()
    } else {
        let dir = args.lockfile.parent().unwrap_or(Path::new(""));
        let found = project_toolchain::find(dir)?;
        // On stderr, so that --json output stays valid JSON.
        eprintln!(
            "tierwatch: checking Rust {}, from {}",
            found.version,
            found.source.display()
        );
        found.version
    };
    let packages: Vec<LockedPackage> = lockfile
        .package
        .into_iter()
        .filter(|p| from_crates_io(p.source.as_deref()))
        .map(|p| LockedPackage {
            name: p.name,
            version: p.version,
        })
        .collect();
    let results = load_results(&args.results)?;
    if results.format != RESULTS_FORMAT {
        bail!(
            "{} has results format {}, but this tierwatch reads format {} only",
            args.results,
            results.format,
            RESULTS_FORMAT
        );
    }
    let today = unix_now()? / SECONDS_PER_DAY;
    if let Some(days) = stale_days(&results.date, today) {
        eprintln!(
            "tierwatch: warning: these results are from {}, {days} days ago; \
             the weekly run may have stopped",
            results.date
        );
    }
    let chosen_targets = if args.targets.is_empty() {
        pinned_targets(&args.lockfile, &results)?
    } else {
        args.targets.clone()
    };
    let reports = report(&results, &packages, &toolchain, &chosen_targets)?;
    let targets = if chosen_targets.is_empty() {
        results.targets.len()
    } else {
        chosen_targets.len()
    };
    // A failure of another version says nothing certain about the locked
    // one, so only exact matches count.
    let locked_version_fails = reports
        .iter()
        .any(|r| r.same_version() && !r.fails_on.is_empty());
    let text = if args.json {
        let targets: &[String] = if chosen_targets.is_empty() {
            &results.targets
        } else {
            &chosen_targets
        };
        serde_json::to_string_pretty(&JsonReport {
            results_date: &results.date,
            toolchain: &toolchain,
            targets,
            crates_io_packages: packages.len(),
            dependencies: &reports,
        })
        .context("writing the report as JSON")?
    } else {
        render(&results, &reports, packages.len(), &toolchain, targets)
    };
    Ok(LockfileReport {
        text,
        locked_version_fails,
    })
}

/// The targets that `rust-toolchain.toml` next to the lockfile lists and
/// the results checked; empty, meaning every checked target, when it lists
/// none of them. Notes on stderr which targets it used and which it left out.
fn pinned_targets(lockfile: &Path, results: &ResultsFile) -> anyhow::Result<Vec<String>> {
    let dir = lockfile.parent().unwrap_or(Path::new(""));
    let Some((listed, source)) = project_toolchain::find_targets(dir)? else {
        return Ok(Vec::new());
    };
    let (checked, unchecked): (Vec<String>, Vec<String>) = listed
        .into_iter()
        .partition(|t| results.targets.contains(t));
    if !unchecked.is_empty() {
        eprintln!(
            "tierwatch: {} also lists {}, which tierwatch does not check",
            source.display(),
            unchecked.join(", ")
        );
    }
    if checked.is_empty() {
        eprintln!(
            "tierwatch: none of the targets in {} is checked, so the report covers every \
             checked target",
            source.display()
        );
    } else {
        eprintln!(
            "tierwatch: checking {}, from {}",
            checked.join(", "),
            source.display()
        );
    }
    Ok(checked)
}

/// Seconds in one day.
const SECONDS_PER_DAY: u64 = 86_400;

/// Results older than this many days get a warning: a weekly run has
/// missed at least one week.
const STALE_AFTER_DAYS: u64 = 14;

/// How many days old results from `date` are on `today` (days since
/// 1970-01-01), when that is more than [`STALE_AFTER_DAYS`].
fn stale_days(date: &str, today: u64) -> Option<u64> {
    let age = today.checked_sub(days_from_iso_date(date)?)?;
    (age > STALE_AFTER_DAYS).then_some(age)
}

fn load_results(source: &str) -> anyhow::Result<ResultsFile> {
    if !source.starts_with("https://") {
        return read_json(&PathBuf::from(source));
    }
    let work_dir = WorkDir::create()?;
    let file = work_dir.path().join("results.json");
    match curl_get(source, &file)?.as_str() {
        "200" => {}
        "404" => {
            bail!("{source} returned 404; the site may not have published a results file there yet")
        }
        code => bail!("could not fetch {source}: HTTP status {code}"),
    }
    let text = read_file(&file)?;
    serde_json::from_str(&text).with_context(|| format!("{source} is not a results file"))
}

/// The report as plain text: a summary line, then one paragraph per crate.
fn render(
    results: &ResultsFile,
    reports: &[DependencyReport],
    crates_io_packages: usize,
    toolchain: &str,
    targets: usize,
) -> String {
    let mut out = format!(
        "Weekly run of {date}, Rust {toolchain}, {targets} target{s}: {found} of the \
         {crates_io_packages} crates.io packages in the lockfile are among the {checked} crates \
         tierwatch checks.",
        date = results.date,
        s = if targets == 1 { "" } else { "s" },
        found = reports.len(),
        checked = results.crates.len(),
    );
    if reports.is_empty() {
        let _ = write!(
            out,
            "\n\nTo ask for a crate to be checked, open an issue: {ADD_CRATE_URL}"
        );
    }
    for dependency in reports {
        out.push_str("\n\n");
        out.push_str(&dependency_text(dependency, toolchain, targets));
    }
    out
}

/// The issue form for asking tierwatch to check another crate or target.
const ADD_CRATE_URL: &str =
    "https://github.com/romunac/tierwatch/issues/new?template=add-target-or-crate.yml";

fn dependency_text(dependency: &DependencyReport, toolchain: &str, targets: usize) -> String {
    let mut text = format!("{} {}: ", dependency.name, dependency.locked_version);
    if dependency.same_version() {
        text.push_str("tierwatch checked this version");
    } else {
        let _ = write!(text, "tierwatch checked {}", dependency.checked_version);
    }
    if let Some(declared) = &dependency.declared_rust_version {
        let _ = write!(text, " (declares Rust {declared})");
    }
    text.push_str(", which ");
    let list = |names: &[String]| {
        if names.len() == targets && targets > 1 {
            format!("all {targets} targets")
        } else {
            names.join(", ")
        }
    };
    let mut parts = Vec::new();
    if !dependency.fails_on.is_empty() {
        parts.push(format!("fails on {}", list(&dependency.fails_on)));
    }
    if !dependency.builds_on.is_empty() {
        // After the failures, "the other 9" reads better than nine names.
        let rest = dependency.fails_on.len() + dependency.builds_on.len() == targets;
        if rest && !dependency.fails_on.is_empty() && dependency.builds_on.len() > 1 {
            parts.push(format!(
                "builds on the other {}",
                dependency.builds_on.len()
            ));
        } else {
            parts.push(format!("builds on {}", list(&dependency.builds_on)));
        }
    }
    if !dependency.open_on.is_empty() {
        parts.push(format!(
            "has no definite result on {}",
            list(&dependency.open_on)
        ));
    }
    text.push_str(&parts.join("; "));
    text.push('.');
    if let Some(release) = &dependency.release_for_toolchain {
        match &release.version {
            Some(version) => {
                let _ = write!(
                    text,
                    "\n  The newest release that declares support for Rust {toolchain} is {version}"
                );
                if *version == dependency.locked_version {
                    text.push_str(", the one you have");
                }
                text.push_str("; tierwatch has not checked it.");
                if *version != dependency.locked_version {
                    // A package ID with the version picks this copy when the
                    // lockfile has more than one version of the crate.
                    let _ = write!(
                        text,
                        "\n  To switch, if your Cargo.toml allows it: \
                         cargo update -p {name}@{locked} --precise {version}",
                        name = dependency.name,
                        locked = dependency.locked_version,
                    );
                }
            }
            None => {
                let _ = write!(
                    text,
                    "\n  No release declares support for Rust {toolchain}."
                );
            }
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use tierwatch_core::matrix::ReleaseForToolchain;

    fn dependency() -> DependencyReport {
        DependencyReport {
            name: "lock_api".into(),
            locked_version: "0.4.14".into(),
            checked_version: "0.5.0".into(),
            declared_rust_version: Some("1.95".into()),
            builds_on: Vec::new(),
            fails_on: vec![
                "thumbv6m-none-eabi".into(),
                "x86_64-unknown-linux-gnu".into(),
            ],
            open_on: Vec::new(),
            release_for_toolchain: Some(ReleaseForToolchain {
                toolchain: "1.88".into(),
                version: Some("0.4.14".into()),
                declared_rust_version: Some("1.71.0".into()),
            }),
        }
    }

    #[test]
    fn a_dependency_reads_as_one_paragraph() {
        assert_eq!(
            dependency_text(&dependency(), "1.88", 2),
            "lock_api 0.4.14: tierwatch checked 0.5.0 (declares Rust 1.95), which fails on all \
             2 targets.\n  The newest release that declares support for Rust 1.88 is 0.4.14, \
             the one you have; tierwatch has not checked it."
        );
        let mut newer = dependency();
        newer.locked_version = "0.5.0".into();
        assert!(
            dependency_text(&newer, "1.88", 2).ends_with(
                "tierwatch has not checked it.\n  To switch, if your Cargo.toml allows it: \
                 cargo update -p lock_api@0.5.0 --precise 0.4.14"
            ),
            "{}",
            dependency_text(&newer, "1.88", 2)
        );
        let mut partial = dependency();
        partial.locked_version = "0.5.0".into();
        partial.release_for_toolchain = None;
        partial.builds_on = partial.fails_on.split_off(1);
        assert_eq!(
            dependency_text(&partial, "1.88", 2),
            "lock_api 0.5.0: tierwatch checked this version (declares Rust 1.95), which fails \
             on thumbv6m-none-eabi; builds on x86_64-unknown-linux-gnu."
        );
        partial.builds_on.push("aarch64-unknown-none".into());
        assert_eq!(
            dependency_text(&partial, "1.88", 3),
            "lock_api 0.5.0: tierwatch checked this version (declares Rust 1.95), which fails \
             on thumbv6m-none-eabi; builds on the other 2."
        );
    }

    #[test]
    fn a_single_target_is_named() {
        let mut single = dependency();
        single.fails_on.truncate(1);
        single.release_for_toolchain = None;
        assert_eq!(
            dependency_text(&single, "1.88", 1),
            "lock_api 0.4.14: tierwatch checked 0.5.0 (declares Rust 1.95), which fails on \
             thumbv6m-none-eabi."
        );
    }

    #[test]
    fn results_older_than_two_weeks_are_stale() {
        let day = |d: &str| days_from_iso_date(d).unwrap();
        assert_eq!(stale_days("2026-12-14", day("2026-12-28")), None);
        assert_eq!(stale_days("2026-12-14", day("2026-12-29")), Some(15));
        // A date in the future or one that is not a date never warns.
        assert_eq!(stale_days("2026-12-14", day("2026-12-01")), None);
        assert_eq!(stale_days("soon", day("2026-12-29")), None);
    }

    #[test]
    fn only_crates_io_packages_count() {
        assert!(from_crates_io(Some(
            "registry+https://github.com/rust-lang/crates.io-index"
        )));
        assert!(from_crates_io(Some("sparse+https://index.crates.io/")));
        assert!(!from_crates_io(None));
        assert!(!from_crates_io(Some(
            "git+https://github.com/rust-embedded/heapless#abc"
        )));
    }
}
