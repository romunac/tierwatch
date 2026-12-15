//! A short summary of every weekly run, for the site's history page and
//! `data/history.json`.
//!
//! "Changes since" compares this week with last week only. The history
//! answers the slower questions: is a crate failing for the first time or
//! for months, and is the number of crates that build on old compilers
//! going up or down.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::compare::{CellChange, Comparison};
use crate::matrix::ResultsFile;
use crate::site::{Lookup, Verdict, thousands};

/// File name of the history in the site's data directory.
pub const HISTORY_FILE: &str = "history.json";

/// Path of the history page, relative to the site's root.
pub const HISTORY_PAGE_PATH: &str = "history.html";

/// One weekly run in a few numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSummary {
    /// Date of the run, `YYYY-MM-DD`.
    pub date: String,
    /// How many crates the run checked.
    pub crates: usize,
    /// How many build targets the run checked.
    pub targets: usize,
    /// How many results a complete run has.
    pub expected_checks: usize,
    /// How many checks have a result.
    pub checks_with_result: usize,
    /// How many checks passed.
    pub passed: usize,
    /// One entry per toolchain, newest first.
    pub toolchains: Vec<ToolchainSummary>,
}

/// One toolchain of one run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolchainSummary {
    /// The toolchain, such as `1.88`.
    pub toolchain: String,
    /// Crates that build in both modes on every build target.
    pub builds_everywhere: usize,
    /// Crates that fail in both modes on at least one build target, in the
    /// run's crate order.
    pub failing: Vec<String>,
}

impl RunSummary {
    /// Summarises one results file.
    #[must_use]
    pub fn of(results: &ResultsFile) -> Self {
        let lookup = Lookup::new(results);
        let toolchains = results
            .toolchains
            .iter()
            .map(|toolchain| {
                let mut builds_everywhere = 0;
                let mut failing = Vec::new();
                for krate in &results.crates {
                    let verdicts: Vec<Verdict> = results
                        .targets
                        .iter()
                        .map(|t| lookup.verdict(&krate.name, t, toolchain))
                        .collect();
                    if verdicts.iter().all(|v| *v == Verdict::Builds) {
                        builds_everywhere += 1;
                    }
                    if verdicts.contains(&Verdict::Fails) {
                        failing.push(krate.name.clone());
                    }
                }
                ToolchainSummary {
                    toolchain: toolchain.clone(),
                    builds_everywhere,
                    failing,
                }
            })
            .collect();
        RunSummary {
            date: results.date.clone(),
            crates: results.crates.len(),
            targets: results.targets.len(),
            expected_checks: results.expected_checks,
            checks_with_result: results.results.len(),
            passed: results.summary.get("pass").copied().unwrap_or(0),
            toolchains,
        }
    }

    /// Every crate that fails with some toolchain on some target, in the
    /// order first seen.
    #[must_use]
    pub fn failing_crates(&self) -> Vec<&str> {
        let mut seen = BTreeSet::new();
        self.toolchains
            .iter()
            .flat_map(|t| t.failing.iter())
            .filter(|name| seen.insert(name.as_str()))
            .map(String::as_str)
            .collect()
    }
}

/// How long `krate` has failed with `toolchain`, going back through `runs`
/// (newest first) from the newest: the oldest run of the unbroken streak of
/// runs in which it fails somewhere, and how many runs the streak holds.
/// `None` when it does not fail in the newest run.
#[must_use]
pub fn failing_streak<'a>(
    runs: &'a [RunSummary],
    krate: &str,
    toolchain: &str,
) -> Option<(&'a str, usize)> {
    let fails = |run: &RunSummary| {
        run.toolchains
            .iter()
            .any(|t| t.toolchain == toolchain && t.failing.iter().any(|name| name == krate))
    };
    let streak = runs.iter().take_while(|run| fails(run)).count();
    let oldest = runs[..streak].last()?;
    Some((oldest.date.as_str(), streak))
}

/// A short Markdown summary of one run, for the run's page in GitHub
/// Actions (`$GITHUB_STEP_SUMMARY`), so a maintainer sees the outcome
/// without opening the site.
#[must_use]
pub fn markdown_summary(run: &RunSummary, changes: Option<&Comparison>) -> String {
    let mut out = format!(
        "## tierwatch run of {}\n\n{} of {} checks passed",
        run.date,
        thousands(run.passed),
        thousands(run.expected_checks)
    );
    if run.checks_with_result < run.expected_checks {
        let _ = write!(
            out,
            "; {} have no result",
            thousands(run.expected_checks - run.checks_with_result)
        );
    }
    out.push_str(".\n\n| Compiler | Crates that build on every target | Crates that fail somewhere |\n|---|---|---|\n");
    for toolchain in &run.toolchains {
        let failing = if toolchain.failing.is_empty() {
            "none".to_owned()
        } else {
            toolchain.failing.join(", ")
        };
        let _ = writeln!(
            out,
            "| Rust {} | {} of {} | {failing} |",
            toolchain.toolchain, toolchain.builds_everywhere, run.crates
        );
    }
    if let Some(changes) = changes {
        let _ = write!(
            out,
            "\nSince {}: {} newly failing, {} newly building.\n",
            changes.previous_date,
            changes.newly_failing.len(),
            changes.newly_building.len()
        );
        for (cells, verb) in [
            (&changes.newly_failing, "fails"),
            (&changes.newly_building, "builds"),
        ] {
            for (krate, toolchain, targets) in by_crate_and_toolchain(cells) {
                let _ = writeln!(out, "- {krate} on Rust {toolchain} now {verb} on {targets}");
            }
        }
    }
    out
}

/// Changed cells grouped by crate and toolchain, with their targets joined.
fn by_crate_and_toolchain(cells: &[CellChange]) -> Vec<(&str, &str, String)> {
    let mut groups: Vec<(&str, &str, Vec<&str>)> = Vec::new();
    for cell in cells {
        match groups
            .iter_mut()
            .find(|(k, t, _)| *k == cell.crate_name && *t == cell.toolchain)
        {
            Some((_, _, targets)) => targets.push(&cell.target),
            None => groups.push((&cell.crate_name, &cell.toolchain, vec![&cell.target])),
        }
    }
    groups
        .into_iter()
        .map(|(k, t, targets)| (k, t, targets.join(", ")))
        .collect()
}

/// Sorts summaries newest first and drops repeated dates, keeping the first
/// one given for a date.
#[must_use]
pub fn newest_first(mut runs: Vec<RunSummary>) -> Vec<RunSummary> {
    // A stable sort keeps the caller's order within one date.
    runs.sort_by(|a, b| b.date.cmp(&a.date));
    runs.dedup_by(|later, earlier| later.date == earlier.date);
    runs
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::matrix::PinnedCrate;
    use crate::{Outcome, ProbeResult, ResolveMode};

    fn probe(krate: &str, target: &str, toolchain: &str, outcome: &Outcome) -> Vec<ProbeResult> {
        ResolveMode::ALL
            .into_iter()
            .map(|mode| ProbeResult {
                crate_name: krate.into(),
                crate_version: "1.0.0".into(),
                declared_rust_version: None,
                toolchain: toolchain.into(),
                target: target.into(),
                mode,
                default_features: false,
                outcome: outcome.clone(),
                duration_ms: 1,
                checked_at: "2026-12-14T05:00:00Z".into(),
            })
            .collect()
    }

    fn results(date: &str) -> ResultsFile {
        let pinned = |name: &str| PinnedCrate {
            name: name.into(),
            version: "1.0.0".into(),
            declared_rust_version: None,
            group: "G".into(),
            releases_for_older_toolchains: Vec::new(),
        };
        let fail = || Outcome::CompileError {
            first_error: "error[E0599]".into(),
        };
        let mut results = Vec::new();
        for target in ["a-none", "b-none"] {
            results.extend(probe("heapless", target, "1.100", &Outcome::Pass));
            results.extend(probe("heapless", target, "1.88", &Outcome::Pass));
            results.extend(probe("bytes", target, "1.100", &Outcome::Pass));
        }
        results.extend(probe("bytes", "a-none", "1.88", &fail()));
        results.extend(probe("bytes", "b-none", "1.88", &Outcome::Pass));
        ResultsFile {
            format: 1,
            date: date.into(),
            versions_picked_at: format!("{date}T04:20:00Z"),
            toolchains: vec!["1.100".into(), "1.88".into()],
            targets: vec!["a-none".into(), "b-none".into()],
            crates: vec![pinned("heapless"), pinned("bytes")],
            expected_checks: 16,
            summary: BTreeMap::from([("pass".to_owned(), 14), ("compile-error".to_owned(), 2)]),
            missing: Vec::new(),
            results,
        }
    }

    #[test]
    fn a_run_is_summarised_per_toolchain() {
        let summary = RunSummary::of(&results("2026-12-14"));
        assert_eq!(
            summary,
            RunSummary {
                date: "2026-12-14".into(),
                crates: 2,
                targets: 2,
                expected_checks: 16,
                checks_with_result: 16,
                passed: 14,
                toolchains: vec![
                    ToolchainSummary {
                        toolchain: "1.100".into(),
                        builds_everywhere: 2,
                        failing: Vec::new(),
                    },
                    ToolchainSummary {
                        toolchain: "1.88".into(),
                        builds_everywhere: 1,
                        failing: vec!["bytes".into()],
                    },
                ],
            }
        );
        assert_eq!(summary.failing_crates(), ["bytes"]);
    }

    #[test]
    fn the_json_is_pinned() {
        let summary = RunSummary::of(&results("2026-12-14"));
        assert_eq!(
            serde_json::to_string(&summary).unwrap(),
            r#"{"date":"2026-12-14","crates":2,"targets":2,"expected_checks":16,"checks_with_result":16,"passed":14,"toolchains":[{"toolchain":"1.100","builds_everywhere":2,"failing":[]},{"toolchain":"1.88","builds_everywhere":1,"failing":["bytes"]}]}"#
        );
    }

    #[test]
    fn a_failing_streak_runs_back_to_the_last_build() {
        let mut fixed = RunSummary::of(&results("2026-11-30"));
        fixed.toolchains[1].failing.clear();
        let runs = [
            RunSummary::of(&results("2026-12-14")),
            RunSummary::of(&results("2026-12-07")),
            fixed,
            RunSummary::of(&results("2026-11-23")),
        ];
        assert_eq!(
            failing_streak(&runs, "bytes", "1.88"),
            Some(("2026-12-07", 2))
        );
        assert_eq!(failing_streak(&runs, "bytes", "1.100"), None);
        assert_eq!(failing_streak(&runs, "heapless", "1.88"), None);
        assert_eq!(failing_streak(&[], "bytes", "1.88"), None);
    }

    #[test]
    fn the_markdown_summary_has_a_row_per_compiler_and_the_changes() {
        let mut earlier = results("2026-12-07");
        for result in &mut earlier.results {
            result.outcome = Outcome::Pass;
        }
        let current = results("2026-12-14");
        let changes = crate::compare::compare(&earlier, &current);
        assert_eq!(
            markdown_summary(&RunSummary::of(&current), Some(&changes)),
            "## tierwatch run of 2026-12-14\n\n14 of 16 checks passed.\n\n\
             | Compiler | Crates that build on every target | Crates that fail somewhere |\n\
             |---|---|---|\n\
             | Rust 1.100 | 2 of 2 | none |\n\
             | Rust 1.88 | 1 of 2 | bytes |\n\
             \nSince 2026-12-07: 1 newly failing, 0 newly building.\n\
             - bytes on Rust 1.88 now fails on a-none\n"
        );
    }

    #[test]
    fn runs_are_sorted_newest_first_without_repeated_dates() {
        let runs = ["2026-12-07", "2026-12-21", "2026-12-14", "2026-12-21"]
            .map(|d| RunSummary::of(&results(d)))
            .to_vec();
        let dates: Vec<String> = newest_first(runs).into_iter().map(|r| r.date).collect();
        assert_eq!(dates, ["2026-12-21", "2026-12-14", "2026-12-07"]);
    }
}
