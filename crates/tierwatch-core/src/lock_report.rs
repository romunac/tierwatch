//! What a weekly results file says about the crates in a project's
//! `Cargo.lock`.
//!
//! A team pinned on one compiler wants to know whether the crates it already
//! depends on are among those tierwatch checks, and how they fare on its
//! targets. Reading `Cargo.lock` is the binary's job; this module only
//! matches its packages against the results.

use std::fmt;

use serde::Serialize;

use crate::matrix::{ReleaseForToolchain, ResultsFile};
use crate::site::{Lookup, Verdict};
use crate::toolchain::RustVersion;

/// One package from a `Cargo.lock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedPackage {
    /// Package name.
    pub name: String,
    /// Locked version.
    pub version: String,
}

/// What the results say about one locked package that tierwatch checks.
///
/// Serialised as is by `tierwatch lockfile --json`, so its fields are a
/// public interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DependencyReport {
    /// Package name.
    pub name: String,
    /// The version in the lockfile.
    pub locked_version: String,
    /// The version tierwatch checked, which may differ.
    pub checked_version: String,
    /// The checked version's declared `rust-version`.
    pub declared_rust_version: Option<String>,
    /// Targets where the checked version builds in at least one mode.
    pub builds_on: Vec<String>,
    /// Targets where it fails in both modes.
    pub fails_on: Vec<String>,
    /// Targets with no definite verdict: a timeout, a runner problem, no
    /// result, or no standard library for the target.
    pub open_on: Vec<String>,
    /// The newest release that declares support for the toolchain, when the
    /// checked version does not.
    pub release_for_toolchain: Option<ReleaseForToolchain>,
}

impl DependencyReport {
    /// True when the lockfile has the version tierwatch checked.
    #[must_use]
    pub fn same_version(&self) -> bool {
        self.locked_version == self.checked_version
    }
}

/// Why a report cannot be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportError {
    /// The results file did not check this toolchain.
    UnknownToolchain {
        /// The toolchain asked for.
        asked: String,
        /// The toolchains the results file checked.
        checked: Vec<String>,
    },
    /// The results file did not check this target.
    UnknownTarget {
        /// The target asked for.
        asked: String,
        /// The targets the results file checked.
        checked: Vec<String>,
    },
}

impl fmt::Display for ReportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReportError::UnknownToolchain { asked, checked } => {
                write!(
                    f,
                    "the results do not cover Rust {asked}; they cover {}",
                    checked.join(", ")
                )?;
                match nearest_older(asked, checked) {
                    Some(Nearest::Older(older)) => write!(
                        f,
                        ". Try --toolchain {older}, the newest checked compiler before \
                         {asked}: a crate that builds on {older} usually builds on {asked} too"
                    ),
                    Some(Nearest::OlderThanAll(oldest)) => {
                        write!(f, ". tierwatch checks no compiler older than {oldest}")
                    }
                    None => Ok(()),
                }
            }
            ReportError::UnknownTarget { asked, checked } => write!(
                f,
                "the results do not cover {asked}; they cover {}",
                checked.join(", ")
            ),
        }
    }
}

impl std::error::Error for ReportError {}

/// Reports on every locked package that the results checked, in lockfile
/// order, for one toolchain and the given targets (every checked target when
/// `targets` is empty).
///
/// Packages are matched by name only. crates.io treats `-` and `_` as the
/// same character in a name, so they are matched the same way.
///
/// # Errors
///
/// Fails if the results did not check the toolchain or one of the targets.
pub fn report(
    results: &ResultsFile,
    packages: &[LockedPackage],
    toolchain: &str,
    targets: &[String],
) -> Result<Vec<DependencyReport>, ReportError> {
    // "1.88.1" and "1.88.0" mean the 1.88 the results checked: tierwatch
    // checks the newest patch release of each minor release.
    let Some(toolchain) = results
        .toolchains
        .iter()
        .find(|t| same_release(t, toolchain))
        .map(String::as_str)
    else {
        return Err(ReportError::UnknownToolchain {
            asked: toolchain.to_owned(),
            checked: results.toolchains.clone(),
        });
    };
    if let Some(unknown) = targets.iter().find(|t| !results.targets.contains(t)) {
        return Err(ReportError::UnknownTarget {
            asked: unknown.clone(),
            checked: results.targets.clone(),
        });
    }
    let targets: &[String] = if targets.is_empty() {
        &results.targets
    } else {
        targets
    };

    let lookup = Lookup::new(results);
    let mut reports = Vec::new();
    for package in packages {
        let Some(krate) = results
            .crates
            .iter()
            .find(|c| same_name(&c.name, &package.name))
        else {
            continue;
        };
        let mut builds_on = Vec::new();
        let mut fails_on = Vec::new();
        let mut open_on = Vec::new();
        for target in targets {
            let verdict = lookup.verdict(&krate.name, target, toolchain);
            let list = if verdict.builds() {
                &mut builds_on
            } else if verdict == Verdict::Fails {
                &mut fails_on
            } else {
                &mut open_on
            };
            list.push(target.clone());
        }
        reports.push(DependencyReport {
            name: package.name.clone(),
            locked_version: package.version.clone(),
            checked_version: krate.version.clone(),
            declared_rust_version: krate.declared_rust_version.clone(),
            builds_on,
            fails_on,
            open_on,
            release_for_toolchain: krate
                .releases_for_older_toolchains
                .iter()
                .find(|r| r.toolchain == toolchain)
                .cloned(),
        });
    }
    Ok(reports)
}

/// True when both name the same minor release, such as `1.88` and `1.88.1`.
fn same_release(checked: &str, asked: &str) -> bool {
    match (checked.parse::<RustVersion>(), asked.parse::<RustVersion>()) {
        (Ok(checked), Ok(asked)) => checked.release() == asked.release(),
        _ => checked == asked,
    }
}

/// Which checked toolchain to point to when the one asked for was not
/// checked.
#[derive(Debug, PartialEq, Eq)]
enum Nearest<'a> {
    /// The newest checked toolchain older than the one asked for.
    Older(&'a str),
    /// The one asked for is older than every checked toolchain; this is the
    /// oldest of them.
    OlderThanAll(&'a str),
}

/// `None` when `asked` or no checked toolchain is a Rust version.
fn nearest_older<'a>(asked: &str, checked: &'a [String]) -> Option<Nearest<'a>> {
    let asked = asked.parse::<RustVersion>().ok()?.release();
    let mut versions: Vec<((u32, u32), &str)> = checked
        .iter()
        .filter_map(|c| Some((c.parse::<RustVersion>().ok()?.release(), c.as_str())))
        .collect();
    versions.sort_unstable();
    match versions.iter().rev().find(|(release, _)| *release < asked) {
        Some((_, older)) => Some(Nearest::Older(older)),
        None => versions
            .first()
            .map(|(_, oldest)| Nearest::OlderThanAll(oldest)),
    }
}

/// crates.io's rule: names differ only in case and in `-` against `_` are
/// the same crate.
fn same_name(a: &str, b: &str) -> bool {
    let normal = |c: char| {
        if c == '-' {
            '_'
        } else {
            c.to_ascii_lowercase()
        }
    };
    a.len() == b.len() && a.chars().map(normal).eq(b.chars().map(normal))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::matrix::PinnedCrate;
    use crate::{Outcome, ProbeResult, ResolveMode};

    const CORTEX_M0: &str = "thumbv6m-none-eabi";
    const LINUX: &str = "x86_64-unknown-linux-gnu";

    fn probe(krate: &str, target: &str, mode: ResolveMode, outcome: Outcome) -> ProbeResult {
        ProbeResult {
            crate_name: krate.into(),
            crate_version: "1.0.0".into(),
            declared_rust_version: None,
            toolchain: "1.88".into(),
            target: target.into(),
            mode,
            default_features: false,
            outcome,
            duration_ms: 1,
            checked_at: "2026-12-12T00:00:00Z".into(),
        }
    }

    fn results() -> ResultsFile {
        let pinned = |name: &str, version: &str| PinnedCrate {
            name: name.into(),
            version: version.into(),
            declared_rust_version: Some("1.95".into()),
            group: "G".into(),
            releases_for_older_toolchains: Vec::new(),
        };
        let mut lock_api = pinned("lock_api", "0.5.0");
        lock_api.releases_for_older_toolchains = vec![ReleaseForToolchain {
            toolchain: "1.88".into(),
            version: Some("0.4.14".into()),
            declared_rust_version: Some("1.71.0".into()),
        }];
        let error = || Outcome::CompileError {
            first_error: "error[E0658]".into(),
        };
        let mut results = Vec::new();
        for mode in ResolveMode::ALL {
            results.push(probe("lock_api", CORTEX_M0, mode, error()));
            results.push(probe("lock_api", LINUX, mode, error()));
            results.push(probe("embedded-hal", CORTEX_M0, mode, Outcome::Pass));
        }
        results.push(probe(
            "embedded-hal",
            LINUX,
            ResolveMode::Latest,
            Outcome::Pass,
        ));
        ResultsFile {
            format: 1,
            date: "2026-12-12".into(),
            versions_picked_at: "2026-12-12T00:00:00Z".into(),
            toolchains: vec!["1.100".into(), "1.88".into()],
            targets: vec![CORTEX_M0.into(), LINUX.into()],
            crates: vec![lock_api, pinned("embedded-hal", "1.0.0")],
            expected_checks: 16,
            summary: BTreeMap::new(),
            missing: Vec::new(),
            results,
        }
    }

    fn locked(name: &str, version: &str) -> LockedPackage {
        LockedPackage {
            name: name.into(),
            version: version.into(),
        }
    }

    #[test]
    fn only_checked_crates_are_reported_in_lockfile_order() {
        let packages = [
            locked("embedded_hal", "1.0.0"),
            locked("libc", "0.2.170"),
            locked("lock_api", "0.4.14"),
        ];
        let reports = report(&results(), &packages, "1.88", &[]).unwrap();
        assert_eq!(reports.len(), 2);

        let hal = &reports[0];
        assert_eq!(hal.name, "embedded_hal");
        assert!(hal.same_version());
        assert_eq!(hal.builds_on, [CORTEX_M0]);
        // One mode has no result on Linux, so that target is open.
        assert_eq!(hal.open_on, [LINUX]);
        assert_eq!(hal.release_for_toolchain, None);

        let lock_api = &reports[1];
        assert!(!lock_api.same_version());
        assert_eq!(lock_api.checked_version, "0.5.0");
        assert_eq!(lock_api.fails_on, [CORTEX_M0, LINUX]);
        assert_eq!(
            lock_api
                .release_for_toolchain
                .as_ref()
                .and_then(|r| r.version.as_deref()),
            Some("0.4.14")
        );
    }

    #[test]
    fn targets_narrow_the_report() {
        let packages = [locked("lock_api", "0.5.0")];
        let reports = report(&results(), &packages, "1.88", &[LINUX.into()]).unwrap();
        assert_eq!(reports[0].fails_on, [LINUX]);
        assert_eq!(reports[0].builds_on, Vec::<String>::new());
    }

    #[test]
    fn unknown_toolchains_and_targets_are_refused() {
        let error = report(&results(), &[], "1.70", &[]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the results do not cover Rust 1.70; they cover 1.100, 1.88. tierwatch checks no \
             compiler older than 1.88"
        );
        let error = report(&results(), &[], "1.90", &[]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the results do not cover Rust 1.90; they cover 1.100, 1.88. Try --toolchain 1.88, \
             the newest checked compiler before 1.90: a crate that builds on 1.88 usually \
             builds on 1.90 too"
        );
        let error = report(&results(), &[], "stable", &[]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the results do not cover Rust stable; they cover 1.100, 1.88"
        );
        let error = report(&results(), &[], "1.88", &["avr-none".into()]).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("the results do not cover avr-none")
        );
    }

    #[test]
    fn a_patch_release_matches_its_minor_release() {
        let packages = [locked("lock_api", "0.5.0")];
        let reports = report(&results(), &packages, "1.88.1", &[]).unwrap();
        assert_eq!(reports[0].fails_on.len(), 2);
        assert!(report(&results(), &packages, "1.89.0", &[]).is_err());
    }

    #[test]
    fn names_match_like_crates_io() {
        assert!(same_name("embedded-hal", "embedded_hal"));
        assert!(same_name("Serde", "serde"));
        assert!(!same_name("serde", "serde_json"));
    }
}
