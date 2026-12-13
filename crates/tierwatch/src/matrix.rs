//! `tierwatch matrix`: one job of the weekly run, which checks every pinned
//! crate on one toolchain for a list of targets.
//!
//! A job does the same work as many `tierwatch probe` runs, in an order that
//! saves most of the time:
//!
//! - Each target's standard library is installed once per job.
//! - Cargo picks dependency versions without looking at the target, so one
//!   lockfile per crate, mode and feature setting serves every target.
//! - All checks share one build directory, so a dependency that many crates
//!   use, such as `serde`, is checked once per target instead of once per
//!   crate.
//!
//! The job file is rewritten after each crate, so a job that runs out of
//! time still leaves every finished result behind. A step that ends in an
//! `infra-error`, such as a network hiccup while Cargo downloads, is tried
//! once more after a short pause, so a passing glitch does not leave a hole
//! in a week's results.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use anyhow::{Context, bail};
use semver::Version;
use tierwatch_core::catalog::TargetSelection;
use tierwatch_core::index::CrateName;
use tierwatch_core::matrix::{JobFile, PinnedCrate, VersionsFile};
use tierwatch_core::probe::{ProbeSpec, TargetTriple};
use tierwatch_core::timestamp::rfc3339_utc;
use tierwatch_core::toolchain::RustVersion;
use tierwatch_core::{Outcome, ProbeResult, ResolveMode};

use crate::files::{Layout, read_json, read_toml, write_json};
use crate::probe::{
    DEFAULT_TIMEOUT_SECONDS, WorkDir, cargo_check, duration_ms, generate_lockfile, install_target,
    parse_supported_toolchain, unix_now, write_probe_crate,
};
use crate::targets::load_toolchains;

/// Options for `tierwatch matrix`.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct MatrixArgs {
    /// Installed Rust toolchain to check with; must be listed in
    /// toolchains.toml
    #[arg(long, value_parser = parse_supported_toolchain)]
    pub toolchain: RustVersion,

    /// Target to check; repeat for more [default: every build target in
    /// targets.toml]
    #[arg(long = "target", value_name = "TRIPLE")]
    pub targets: Vec<TargetTriple>,

    /// Check only this crate; repeat for more [default: every pinned crate]
    #[arg(long = "crate", value_name = "CRATE")]
    pub crates: Vec<CrateName>,

    /// Directory that holds toolchains.toml and targets.toml
    #[arg(long, value_name = "DIR", default_value = "config")]
    pub config: PathBuf,

    /// Pinned crate versions, as written by `tierwatch versions`
    #[arg(long, value_name = "FILE", default_value = "versions.json")]
    pub versions: PathBuf,

    /// Stop each Cargo step after this many seconds
    #[arg(long, value_name = "SECONDS", default_value_t = DEFAULT_TIMEOUT_SECONDS,
          value_parser = clap::value_parser!(u64).range(1..))]
    pub timeout: u64,

    /// File to write the job's results to
    #[arg(long, value_name = "FILE")]
    pub out: PathBuf,
}

/// What one job checks, after the arguments are checked against the config.
#[derive(Debug, Clone, PartialEq, Eq)]
struct JobPlan {
    toolchain: RustVersion,
    targets: Vec<TargetTriple>,
    crates: Vec<PinnedCrate>,
}

/// Runs one job and writes its job file. Returns a one-line summary.
///
/// A failed build is a result, not an error.
///
/// # Errors
///
/// Fails if the config or versions file is invalid or does not cover the
/// arguments, if the toolchain is not installed, or if the job file cannot
/// be written. Results checked before the error stay in the job file.
pub fn run(args: &MatrixArgs) -> anyhow::Result<String> {
    let plan = plan(args)?;
    let work_dir = WorkDir::create()?;
    let timeout = Duration::from_secs(args.timeout);

    let mut job = JobFile {
        toolchain: plan.toolchain.to_string(),
        targets: plan.targets.iter().map(ToString::to_string).collect(),
        started_at: rfc3339_utc(unix_now()?),
        finished_at: None,
        results: Vec::new(),
    };
    write_json(&args.out, &job, Layout::Compact)?;

    let toolchain = plan.toolchain.to_string();
    let mut unavailable = HashMap::new();
    for target in &plan.targets {
        if let Some(outcome) = install_target(&toolchain, target, work_dir.path(), timeout)? {
            eprintln!("tierwatch: {target} cannot be installed on Rust {toolchain}");
            unavailable.insert(target.clone(), outcome);
        }
    }

    let build_dir = work_dir.path().join("build");
    for (number, pinned) in plan.crates.iter().enumerate() {
        let checks = CrateChecks {
            plan: &plan,
            pinned,
            unavailable: &unavailable,
            crate_dir: &work_dir.path().join(format!("crate-{number}")),
            build_dir: &build_dir,
            timeout,
        };
        let results = checks.run()?;
        let passed = results.iter().filter(|r| r.outcome.is_pass()).count();
        eprintln!(
            "tierwatch: [{}/{}] {} {}: {passed} of {} checks pass",
            number + 1,
            plan.crates.len(),
            pinned.name,
            pinned.version,
            results.len()
        );
        job.results.extend(results);
        write_json(&args.out, &job, Layout::Compact)?;
    }

    job.finished_at = Some(rfc3339_utc(unix_now()?));
    write_json(&args.out, &job, Layout::Compact)?;
    let passed = job.results.iter().filter(|r| r.outcome.is_pass()).count();
    Ok(format!(
        "Rust {toolchain}: {passed} of {} checks pass; results in {}",
        job.results.len(),
        args.out.display()
    ))
}

/// Checks the arguments against the config and the versions file.
fn plan(args: &MatrixArgs) -> anyhow::Result<JobPlan> {
    let toolchains = load_toolchains(&args.config.join("toolchains.toml"))?;
    if !toolchains.stable.contains(&args.toolchain) {
        bail!(
            "Rust {} is not listed in {}, so its results would not be merged",
            args.toolchain,
            args.config.join("toolchains.toml").display()
        );
    }

    let selection: TargetSelection = read_toml(&args.config.join("targets.toml"))?;
    let build_targets = selection
        .build
        .iter()
        .map(|triple| {
            triple
                .parse::<TargetTriple>()
                .with_context(|| format!("targets.toml lists {triple}"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let targets = pick(
        &build_targets,
        &args.targets,
        |t| t,
        "build target in targets.toml",
    )?;

    let versions: VersionsFile = read_json(&args.versions)?;
    let names = versions
        .crates
        .iter()
        .map(|pinned| pinned.name.as_str())
        .collect::<Vec<_>>();
    let wanted = args
        .crates
        .iter()
        .map(CrateName::as_str)
        .collect::<Vec<_>>();
    let picked: Vec<String> = pick(&names, &wanted, |name| name, "crate in the versions file")?
        .into_iter()
        .map(str::to_owned)
        .collect();
    let crates = versions
        .crates
        .into_iter()
        .filter(|pinned| picked.contains(&pinned.name))
        .collect();

    Ok(JobPlan {
        toolchain: args.toolchain,
        targets,
        crates,
    })
}

/// The items to use: all of `available` when nothing was asked for,
/// otherwise the asked-for items in the order of `available`.
fn pick<T: Clone + PartialEq, K: PartialEq + std::fmt::Display>(
    available: &[T],
    asked: &[K],
    key: impl Fn(&T) -> &K,
    what: &str,
) -> anyhow::Result<Vec<T>> {
    if asked.is_empty() {
        return Ok(available.to_vec());
    }
    if let Some(unknown) = asked
        .iter()
        .find(|asked| !available.iter().any(|item| key(item) == *asked))
    {
        bail!("{unknown} is not a {what}");
    }
    Ok(available
        .iter()
        .filter(|item| asked.contains(key(item)))
        .cloned()
        .collect())
}

/// All checks of one crate in one job.
struct CrateChecks<'a> {
    plan: &'a JobPlan,
    pinned: &'a PinnedCrate,
    unavailable: &'a HashMap<TargetTriple, Outcome>,
    crate_dir: &'a Path,
    build_dir: &'a Path,
    timeout: Duration,
}

impl CrateChecks<'_> {
    /// Every target and mode, in target order, then mode order.
    fn run(&self) -> anyhow::Result<Vec<ProbeResult>> {
        let crate_name: CrateName = self
            .pinned
            .name
            .parse()
            .with_context(|| format!("the versions file lists {}", self.pinned.name))?;
        let crate_version: Version = self.pinned.version.parse().with_context(|| {
            format!(
                "the versions file pins {} to {}",
                self.pinned.name, self.pinned.version
            )
        })?;

        let mut results = Vec::with_capacity(self.plan.targets.len() * ResolveMode::ALL.len());
        // One lockfile per mode and feature setting; it does not depend on
        // the target.
        let mut lockfiles: BTreeMap<(usize, bool), Option<Outcome>> = BTreeMap::new();
        for target in &self.plan.targets {
            for (mode_index, mode) in ResolveMode::ALL.into_iter().enumerate() {
                let spec = ProbeSpec {
                    crate_name: crate_name.clone(),
                    crate_version: crate_version.clone(),
                    toolchain: self.plan.toolchain,
                    default_features: ProbeSpec::default_features_for(target),
                    target: target.clone(),
                    mode,
                };
                let dir = self
                    .crate_dir
                    .join(format!("{mode_index}-{}", spec.default_features));
                let checked_at = rfc3339_utc(unix_now()?);
                let (outcome, duration) = if let Some(outcome) = self.unavailable.get(target) {
                    (outcome.clone(), Duration::ZERO)
                } else {
                    let lockfile = lockfiles
                        .entry((mode_index, spec.default_features))
                        .or_insert_with(|| self.prepare(&spec, &dir))
                        .clone();
                    match lockfile {
                        Some(outcome) => (outcome, Duration::ZERO),
                        None => self.check(&spec, &dir),
                    }
                };
                results.push(ProbeResult {
                    crate_name: self.pinned.name.clone(),
                    crate_version: self.pinned.version.clone(),
                    declared_rust_version: self.pinned.declared_rust_version.clone(),
                    toolchain: spec.toolchain.to_string(),
                    target: spec.target.to_string(),
                    mode,
                    default_features: spec.default_features,
                    outcome,
                    duration_ms: duration_ms(duration),
                    checked_at,
                });
            }
        }
        // Every probe crate of this crate is done; free the disk space.
        match fs::remove_dir_all(self.crate_dir) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => eprintln!(
                "tierwatch: warning: could not delete {}: {error}",
                self.crate_dir.display()
            ),
            _ => {}
        }
        Ok(results)
    }

    /// Writes the probe crate and its lockfile. Returns the outcome every
    /// check of this crate gets when there is no lockfile.
    fn prepare(&self, spec: &ProbeSpec, dir: &Path) -> Option<Outcome> {
        retry_infra_error(
            || {
                let prepared = write_probe_crate(spec, dir)
                    .and_then(|()| generate_lockfile(dir, self.timeout));
                prepared.unwrap_or_else(|error| Some(infra_error(&error)))
            },
            |outcome| matches!(outcome, Some(Outcome::InfraError { .. })),
            RETRY_PAUSE,
        )
    }

    /// Runs `cargo check`. A problem running it is recorded, not raised, so
    /// one broken check never stops the other few thousand.
    fn check(&self, spec: &ProbeSpec, dir: &Path) -> (Outcome, Duration) {
        retry_infra_error(
            || {
                cargo_check(
                    dir,
                    &spec.toolchain.to_string(),
                    &spec.target,
                    Some(self.build_dir),
                    self.timeout,
                )
                .unwrap_or_else(|error| (infra_error(&error), Duration::ZERO))
            },
            |(outcome, _)| matches!(outcome, Outcome::InfraError { .. }),
            RETRY_PAUSE,
        )
    }
}

/// How long to wait before trying a step again after an `infra-error`.
const RETRY_PAUSE: Duration = Duration::from_secs(10);

/// Runs `step`, and once more after `pause` if `is_infra_error` says the
/// first try hit a runner problem. The second try's outcome stands, so a
/// problem that persists is still recorded. Timeouts and compile errors are
/// never retried: they would take as long, or fail the same way, again.
fn retry_infra_error<T>(
    mut step: impl FnMut() -> T,
    is_infra_error: impl Fn(&T) -> bool,
    pause: Duration,
) -> T {
    let first = step();
    if !is_infra_error(&first) {
        return first;
    }
    thread::sleep(pause);
    step()
}

fn infra_error(error: &anyhow::Error) -> Outcome {
    Outcome::InfraError {
        message: format!("{error:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_keeps_the_config_order() {
        let available = ["a", "b", "c"];
        assert_eq!(
            pick(&available, &[], |x| x, "letter").unwrap(),
            ["a", "b", "c"]
        );
        assert_eq!(
            pick(&available, &["c", "a"], |x| x, "letter").unwrap(),
            ["a", "c"]
        );
    }

    #[test]
    fn infra_errors_are_tried_once_more() {
        let infra = || Outcome::InfraError {
            message: "spurious network error".into(),
        };
        let is_infra = |o: &Outcome| matches!(o, Outcome::InfraError { .. });

        // A passing glitch: the second try's pass stands.
        let mut tries = vec![Outcome::Pass, infra()];
        let outcome = retry_infra_error(|| tries.pop().unwrap(), is_infra, Duration::ZERO);
        assert_eq!(outcome, Outcome::Pass);
        assert_eq!(tries, Vec::new());

        // A lasting problem is recorded after the second try.
        let mut calls = 0;
        let outcome = retry_infra_error(
            || {
                calls += 1;
                infra()
            },
            is_infra,
            Duration::ZERO,
        );
        assert_eq!((outcome, calls), (infra(), 2));

        // Anything else is never retried.
        let mut calls = 0;
        let outcome = retry_infra_error(
            || {
                calls += 1;
                Outcome::Timeout { seconds: 600 }
            },
            is_infra,
            Duration::ZERO,
        );
        assert_eq!((outcome, calls), (Outcome::Timeout { seconds: 600 }, 1));
    }

    #[test]
    fn pick_names_what_is_unknown() {
        let error = pick(&["a"], &["z"], |x| x, "letter").unwrap_err();
        assert_eq!(error.to_string(), "z is not a letter");
    }
}
