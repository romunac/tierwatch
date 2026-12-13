//! The weekly matrix: every crate, target, toolchain and resolve mode.
//!
//! A weekly run has three kinds of file, all JSON:
//!
//! 1. A [`VersionsFile`], written once at the start, pins the crate versions
//!    so every job checks the same release even if a new one comes out
//!    during the run.
//! 2. One [`JobFile`] per job holds the results of one toolchain on its
//!    targets.
//! 3. [`merge`] checks the job files against the plan and combines them into
//!    one dated [`ResultsFile`], the file the site reads.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{ProbeResult, ResolveMode};

/// Version of the [`ResultsFile`] format. Bump it on any change that could
/// break a reader of the published JSON.
pub const RESULTS_FORMAT: u32 = 1;

/// One crate version that a weekly run checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedCrate {
    /// Crate name on crates.io.
    pub name: String,
    /// The release checked: the newest one that is not yanked or a
    /// pre-release when the run started.
    pub version: String,
    /// That release's declared `rust-version`, if it has one.
    pub declared_rust_version: Option<String>,
    /// Heading the crate appears under on the site.
    pub group: String,
    /// For each checked toolchain older than `declared_rust_version`, the
    /// newest release that declares support for it, read from the same
    /// index file. tierwatch does not check these releases; they say where
    /// a team pinned on that toolchain could look first.
    ///
    /// Empty when the checked release declares no `rust-version` or supports
    /// every checked toolchain, and in files written before this field
    /// existed (December 2026).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub releases_for_older_toolchains: Vec<ReleaseForToolchain>,
}

/// The newest release of a crate that declares support for one toolchain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseForToolchain {
    /// The toolchain, such as `1.88`.
    pub toolchain: String,
    /// The newest release that is not yanked or a pre-release and declares
    /// a `rust-version` no newer than the toolchain, or declares none.
    /// `null` when no release does.
    pub version: Option<String>,
    /// That release's declared `rust-version`, if it has one.
    pub declared_rust_version: Option<String>,
}

/// The crate versions for one weekly run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionsFile {
    /// RFC 3339 timestamp of when the index was read.
    pub picked_at: String,
    /// One entry per crate, in config order.
    pub crates: Vec<PinnedCrate>,
}

/// The results of one job: one toolchain on one or more targets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobFile {
    /// Toolchain the job checked with, such as `1.88`.
    pub toolchain: String,
    /// Targets the job checked.
    pub targets: Vec<String>,
    /// RFC 3339 timestamp of when the job started.
    pub started_at: String,
    /// When the job finished; `null` while it runs, so a file left by a job
    /// that was stopped part way through shows that it is incomplete.
    pub finished_at: Option<String>,
    /// The checks done so far.
    pub results: Vec<ProbeResult>,
}

/// What one check is about. Every crate has exactly one result per key in a
/// complete run.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CheckKey {
    /// Crate name on crates.io.
    pub crate_name: String,
    /// Toolchain under test.
    pub toolchain: String,
    /// Target triple under test.
    pub target: String,
    /// How dependency versions were picked.
    pub mode: ResolveMode,
}

impl CheckKey {
    /// The key of a result.
    #[must_use]
    pub fn of(result: &ProbeResult) -> Self {
        CheckKey {
            crate_name: result.crate_name.clone(),
            toolchain: result.toolchain.clone(),
            target: result.target.clone(),
            mode: result.mode,
        }
    }
}

impl fmt::Display for CheckKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mode = match self.mode {
            ResolveMode::Latest => "latest",
            ResolveMode::MsrvAware => "msrv-aware",
        };
        write!(
            f,
            "{} on {} with Rust {} ({mode})",
            self.crate_name, self.target, self.toolchain
        )
    }
}

/// Everything a complete weekly run covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatrixSpec {
    /// Stable toolchains, newest first.
    pub toolchains: Vec<String>,
    /// Targets that get build checks, in config order.
    pub targets: Vec<String>,
    /// The pinned crates, in config order.
    pub crates: Vec<PinnedCrate>,
}

impl MatrixSpec {
    /// How many results a complete run has.
    #[must_use]
    pub fn expected_checks(&self) -> usize {
        self.crates.len() * self.targets.len() * self.toolchains.len() * ResolveMode::ALL.len()
    }
}

/// The merged results of one weekly run, as published.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultsFile {
    /// Version of this format; see [`RESULTS_FORMAT`].
    pub format: u32,
    /// Date of the run, `YYYY-MM-DD` in UTC.
    pub date: String,
    /// RFC 3339 timestamp of when the crate versions were picked.
    pub versions_picked_at: String,
    /// Stable toolchains, newest first.
    pub toolchains: Vec<String>,
    /// Targets that got build checks, in config order.
    pub targets: Vec<String>,
    /// The crate versions checked, in config order.
    pub crates: Vec<PinnedCrate>,
    /// How many results a complete run has.
    pub expected_checks: usize,
    /// Number of results per outcome status, plus `missing` for checks with
    /// no result.
    pub summary: BTreeMap<String, usize>,
    /// Checks with no result, because their job failed or was stopped.
    pub missing: Vec<CheckKey>,
    /// Every result, sorted by crate, target, toolchain and mode in the
    /// order of the lists above.
    pub results: Vec<ProbeResult>,
}

/// Everything that stops job files from being merged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeError {
    problems: Vec<String>,
}

impl MergeError {
    /// One sentence per problem found.
    #[must_use]
    pub fn problems(&self) -> &[String] {
        &self.problems
    }
}

impl fmt::Display for MergeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Thousands of identical problems help nobody; the count says enough.
        const SHOWN: usize = 10;
        let shown = self
            .problems
            .iter()
            .take(SHOWN)
            .cloned()
            .collect::<Vec<_>>();
        write!(f, "cannot merge the job files: {}", shown.join("; "))?;
        if self.problems.len() > SHOWN {
            write!(f, "; and {} more", self.problems.len() - SHOWN)?;
        }
        Ok(())
    }
}

impl std::error::Error for MergeError {}

/// Positions in the spec's lists, used to sort results in the same order.
struct Order<'a> {
    crates: HashMap<&'a str, usize>,
    targets: HashMap<&'a str, usize>,
    toolchains: HashMap<&'a str, usize>,
}

impl<'a> Order<'a> {
    fn new(spec: &'a MatrixSpec) -> Self {
        fn positions<'s>(items: impl Iterator<Item = &'s str>) -> HashMap<&'s str, usize> {
            items.enumerate().map(|(i, item)| (item, i)).collect()
        }
        Order {
            crates: positions(spec.crates.iter().map(|c| c.name.as_str())),
            targets: positions(spec.targets.iter().map(String::as_str)),
            toolchains: positions(spec.toolchains.iter().map(String::as_str)),
        }
    }

    /// The sort key, or `None` for a key outside the spec.
    fn of(&self, key: &CheckKey) -> Option<(usize, usize, usize, usize)> {
        let mode = ResolveMode::ALL.iter().position(|m| *m == key.mode)?;
        Some((
            *self.crates.get(key.crate_name.as_str())?,
            *self.targets.get(key.target.as_str())?,
            *self.toolchains.get(key.toolchain.as_str())?,
            mode,
        ))
    }
}

/// Combines job files into one results file.
///
/// Missing checks are listed, not refused, so a week where one job failed
/// still publishes everything else. Anything that would make the published
/// data wrong is refused.
///
/// # Errors
///
/// Fails if a result is outside the spec, checks a crate version other than
/// the pinned one, or appears twice, or if there are no results at all.
pub fn merge(
    spec: &MatrixSpec,
    date: &str,
    versions_picked_at: &str,
    jobs: Vec<JobFile>,
) -> Result<ResultsFile, MergeError> {
    let order = Order::new(spec);
    let pinned: HashMap<&str, &str> = spec
        .crates
        .iter()
        .map(|c| (c.name.as_str(), c.version.as_str()))
        .collect();

    let mut problems = Vec::new();
    let mut keyed: BTreeMap<(usize, usize, usize, usize), ProbeResult> = BTreeMap::new();
    for result in jobs.into_iter().flat_map(|job| job.results) {
        let key = CheckKey::of(&result);
        let Some(position) = order.of(&key) else {
            problems.push(format!("{key} is not part of this run"));
            continue;
        };
        let expected_version = pinned[result.crate_name.as_str()];
        if result.crate_version != expected_version {
            problems.push(format!(
                "{key} checked version {} instead of the pinned {expected_version}",
                result.crate_version
            ));
            continue;
        }
        if keyed.insert(position, result).is_some() {
            problems.push(format!("{key} has more than one result"));
        }
    }
    if keyed.is_empty() && problems.is_empty() {
        problems.push("the job files hold no results".to_owned());
    }
    if !problems.is_empty() {
        return Err(MergeError { problems });
    }

    let missing = missing_checks(spec, &order, &keyed);
    let mut summary: BTreeMap<String, usize> = BTreeMap::new();
    for result in keyed.values() {
        *summary
            .entry(result.outcome.status().to_owned())
            .or_default() += 1;
    }
    summary.insert("missing".to_owned(), missing.len());

    Ok(ResultsFile {
        format: RESULTS_FORMAT,
        date: date.to_owned(),
        versions_picked_at: versions_picked_at.to_owned(),
        toolchains: spec.toolchains.clone(),
        targets: spec.targets.clone(),
        crates: spec.crates.clone(),
        expected_checks: spec.expected_checks(),
        summary,
        missing,
        results: keyed.into_values().collect(),
    })
}

/// Every check in the spec that has no result, in result order.
fn missing_checks(
    spec: &MatrixSpec,
    order: &Order<'_>,
    keyed: &BTreeMap<(usize, usize, usize, usize), ProbeResult>,
) -> Vec<CheckKey> {
    let mut missing = Vec::new();
    for krate in &spec.crates {
        for target in &spec.targets {
            for toolchain in &spec.toolchains {
                for mode in ResolveMode::ALL {
                    let key = CheckKey {
                        crate_name: krate.name.clone(),
                        toolchain: toolchain.clone(),
                        target: target.clone(),
                        mode,
                    };
                    let present = order
                        .of(&key)
                        .is_some_and(|position| keyed.contains_key(&position));
                    if !present {
                        missing.push(key);
                    }
                }
            }
        }
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Outcome;

    fn pinned(name: &str, version: &str) -> PinnedCrate {
        PinnedCrate {
            name: name.into(),
            version: version.into(),
            declared_rust_version: None,
            group: "Test".into(),
            releases_for_older_toolchains: Vec::new(),
        }
    }

    fn spec() -> MatrixSpec {
        MatrixSpec {
            toolchains: vec!["1.100".into(), "1.88".into()],
            targets: vec![
                "thumbv7em-none-eabihf".into(),
                "x86_64-unknown-linux-gnu".into(),
            ],
            crates: vec![pinned("serde", "1.0.230"), pinned("heapless", "0.9.4")],
        }
    }

    fn result(crate_name: &str, version: &str, toolchain: &str, target: &str) -> ProbeResult {
        ProbeResult {
            crate_name: crate_name.into(),
            crate_version: version.into(),
            declared_rust_version: None,
            toolchain: toolchain.into(),
            target: target.into(),
            mode: ResolveMode::Latest,
            default_features: false,
            outcome: Outcome::Pass,
            duration_ms: 1,
            checked_at: "2026-12-13T03:00:00Z".into(),
        }
    }

    fn with_mode(mut result: ProbeResult, mode: ResolveMode) -> ProbeResult {
        result.mode = mode;
        result
    }

    fn job(toolchain: &str, results: Vec<ProbeResult>) -> JobFile {
        JobFile {
            toolchain: toolchain.into(),
            targets: Vec::new(),
            started_at: "2026-12-13T03:00:00Z".into(),
            finished_at: None,
            results,
        }
    }

    /// Every result of the spec for one toolchain.
    fn full_job(toolchain: &str) -> JobFile {
        let spec = spec();
        let mut results = Vec::new();
        for krate in &spec.crates {
            for target in &spec.targets {
                for mode in ResolveMode::ALL {
                    results.push(with_mode(
                        result(&krate.name, &krate.version, toolchain, target),
                        mode,
                    ));
                }
            }
        }
        job(toolchain, results)
    }

    #[test]
    fn complete_runs_merge_in_spec_order() {
        // Jobs in the "wrong" order still give results in spec order.
        let merged = merge(
            &spec(),
            "2026-12-13",
            "2026-12-13T02:59:00Z",
            vec![full_job("1.88"), full_job("1.100")],
        )
        .unwrap();
        assert_eq!(merged.expected_checks, 16);
        assert_eq!(merged.results.len(), 16);
        assert_eq!(merged.missing, Vec::<CheckKey>::new());
        assert_eq!(merged.summary["pass"], 16);
        assert_eq!(merged.summary["missing"], 0);

        let first: Vec<CheckKey> = merged.results.iter().take(5).map(CheckKey::of).collect();
        let key = |toolchain: &str, target: &str, mode| CheckKey {
            crate_name: "serde".into(),
            toolchain: toolchain.into(),
            target: target.into(),
            mode,
        };
        assert_eq!(
            first,
            [
                key("1.100", "thumbv7em-none-eabihf", ResolveMode::Latest),
                key("1.100", "thumbv7em-none-eabihf", ResolveMode::MsrvAware),
                key("1.88", "thumbv7em-none-eabihf", ResolveMode::Latest),
                key("1.88", "thumbv7em-none-eabihf", ResolveMode::MsrvAware),
                key("1.100", "x86_64-unknown-linux-gnu", ResolveMode::Latest),
            ]
        );
        assert_eq!(merged.results[8].crate_name, "heapless");
    }

    #[test]
    fn a_failed_job_leaves_its_checks_missing() {
        let merged = merge(
            &spec(),
            "2026-12-13",
            "2026-12-13T02:59:00Z",
            vec![full_job("1.100")],
        )
        .unwrap();
        assert_eq!(merged.results.len(), 8);
        assert_eq!(merged.missing.len(), 8);
        assert!(merged.missing.iter().all(|key| key.toolchain == "1.88"));
        assert_eq!(merged.summary["missing"], 8);
    }

    #[test]
    fn statuses_are_counted() {
        let mut job = full_job("1.100");
        job.results[0].outcome = Outcome::TargetUnavailable;
        job.results[1].outcome = Outcome::CompileError {
            first_error: "error[E0658]: use of unstable library feature".into(),
        };
        let merged = merge(&spec(), "2026-12-13", "x", vec![job]).unwrap();
        assert_eq!(merged.summary["pass"], 6);
        assert_eq!(merged.summary["target-unavailable"], 1);
        assert_eq!(merged.summary["compile-error"], 1);
    }

    #[test]
    fn wrong_results_are_refused_together() {
        let bad = job(
            "1.88",
            vec![
                result("serde", "1.0.230", "1.88", "thumbv7em-none-eabihf"),
                result("serde", "1.0.230", "1.88", "thumbv7em-none-eabihf"),
                result("heapless", "0.8.0", "1.88", "thumbv7em-none-eabihf"),
                result("libm", "0.2.15", "1.88", "thumbv7em-none-eabihf"),
                result("serde", "1.0.230", "1.92", "thumbv7em-none-eabihf"),
                result("serde", "1.0.230", "1.88", "armv7r-none-eabihf"),
            ],
        );
        let error = merge(&spec(), "2026-12-13", "x", vec![bad]).unwrap_err();
        let problems = error.problems();
        assert_eq!(problems.len(), 5, "{problems:?}");
        assert!(problems[0].contains(
            "serde on thumbv7em-none-eabihf with Rust 1.88 (latest) has more than one result"
        ));
        assert!(problems[1].contains("checked version 0.8.0 instead of the pinned 0.9.4"));
        assert!(problems[2].contains("libm on thumbv7em-none-eabihf"));
        assert!(problems[2].contains("is not part of this run"));
        assert!(problems[3].contains("Rust 1.92"));
        assert!(problems[4].contains("armv7r-none-eabihf"));
    }

    #[test]
    fn no_results_at_all_is_refused() {
        let error = merge(&spec(), "2026-12-13", "x", vec![job("1.88", Vec::new())]).unwrap_err();
        assert_eq!(error.problems(), ["the job files hold no results"]);
    }

    #[test]
    fn long_error_lists_are_shortened() {
        let error = MergeError {
            problems: (0..25).map(|i| format!("problem {i}")).collect(),
        };
        let text = error.to_string();
        assert!(text.contains("problem 9; and 15 more"), "{text}");
        assert!(!text.contains("problem 10"), "{text}");
    }

    #[test]
    fn results_file_shape_is_stable() {
        let merged = merge(
            &spec(),
            "2026-12-13",
            "2026-12-13T02:59:00Z",
            vec![full_job("1.100")],
        )
        .unwrap();
        // The fields appear in this order in the file, which keeps it easy to
        // read from the top.
        let text = serde_json::to_string(&merged).unwrap();
        let positions: Vec<usize> = [
            "format",
            "date",
            "versions_picked_at",
            "toolchains",
            "targets",
            "crates",
            "expected_checks",
            "summary",
            "missing",
            "results",
        ]
        .iter()
        .map(|key| text.find(&format!("\"{key}\":")).unwrap())
        .collect();
        assert!(positions.is_sorted(), "{positions:?}");
        assert!(
            text.starts_with(r#"{"format":1,"date":"2026-12-13","#),
            "{text}"
        );

        let json = serde_json::to_value(&merged).unwrap();
        assert_eq!(json["format"], 1);
        assert_eq!(
            json["missing"][0],
            serde_json::json!({
                "crate_name": "serde",
                "toolchain": "1.88",
                "target": "thumbv7em-none-eabihf",
                "mode": "latest"
            })
        );
        let back: ResultsFile = serde_json::from_value(json).unwrap();
        assert_eq!(back, merged);
    }
}
