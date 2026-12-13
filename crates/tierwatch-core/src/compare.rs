//! What changed between two weekly runs.
//!
//! The question a weekly tracker has to answer first is "what broke, and
//! what got fixed, since last time". Only cells with a definite verdict in
//! both runs are compared, so a timeout or a missing result never shows up
//! as a regression or a fix.

use crate::matrix::ResultsFile;
use crate::site::{Lookup, Verdict};

/// One crate, target and toolchain cell that went from building to failing
/// or back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellChange {
    /// Crate name.
    pub crate_name: String,
    /// Target triple.
    pub target: String,
    /// Toolchain, such as `1.88`.
    pub toolchain: String,
    /// The verdict in the earlier run.
    pub before: Verdict,
    /// The verdict in the later run.
    pub after: Verdict,
}

/// A crate whose pinned release changed between the runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionChange {
    /// Crate name.
    pub crate_name: String,
    /// The release the earlier run checked.
    pub before: String,
    /// The release the later run checked.
    pub after: String,
}

/// Everything that changed between two runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    /// Date of the earlier run.
    pub previous_date: String,
    /// Cells that built before and fail now, in the later run's order.
    pub newly_failing: Vec<CellChange>,
    /// Cells that failed before and build now, in the later run's order.
    pub newly_building: Vec<CellChange>,
    /// Crates checked at a different release, in the later run's order.
    pub new_versions: Vec<VersionChange>,
}

impl Comparison {
    /// The pinned release a crate had in the earlier run, if it changed.
    #[must_use]
    pub fn previous_version(&self, crate_name: &str) -> Option<&str> {
        self.new_versions
            .iter()
            .find(|v| v.crate_name == crate_name)
            .map(|v| v.before.as_str())
    }
}

/// Compares an earlier run with a later one. Crates, targets and toolchains
/// that only one of the runs has are left out: a new toolchain is not a
/// change in any crate.
#[must_use]
pub fn compare(previous: &ResultsFile, current: &ResultsFile) -> Comparison {
    let before = Lookup::new(previous);
    let after = Lookup::new(current);
    let mut comparison = Comparison {
        previous_date: previous.date.clone(),
        newly_failing: Vec::new(),
        newly_building: Vec::new(),
        new_versions: Vec::new(),
    };

    for krate in &current.crates {
        let Some(earlier) = previous.crates.iter().find(|c| c.name == krate.name) else {
            continue;
        };
        if earlier.version != krate.version {
            comparison.new_versions.push(VersionChange {
                crate_name: krate.name.clone(),
                before: earlier.version.clone(),
                after: krate.version.clone(),
            });
        }
        for target in current
            .targets
            .iter()
            .filter(|t| previous.targets.contains(t))
        {
            for toolchain in current
                .toolchains
                .iter()
                .filter(|t| previous.toolchains.contains(t))
            {
                let was = before.verdict(&krate.name, target, toolchain);
                let now = after.verdict(&krate.name, target, toolchain);
                if !(was.is_known() && now.is_known()) || was.builds() == now.builds() {
                    continue;
                }
                let change = CellChange {
                    crate_name: krate.name.clone(),
                    target: target.clone(),
                    toolchain: toolchain.clone(),
                    before: was,
                    after: now,
                };
                if now.builds() {
                    comparison.newly_building.push(change);
                } else {
                    comparison.newly_failing.push(change);
                }
            }
        }
    }
    comparison
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::matrix::PinnedCrate;
    use crate::{Outcome, ProbeResult, ResolveMode};

    const TARGETS: [&str; 2] = ["thumbv6m-none-eabi", "x86_64-unknown-linux-gnu"];

    fn run(
        date: &str,
        version: &str,
        toolchains: &[&str],
        cells: &[(&str, &str, Outcome)],
    ) -> ResultsFile {
        let mut results = Vec::new();
        for (target, toolchain, outcome) in cells {
            for mode in ResolveMode::ALL {
                results.push(ProbeResult {
                    crate_name: "heapless".into(),
                    crate_version: version.into(),
                    declared_rust_version: None,
                    toolchain: (*toolchain).into(),
                    target: (*target).into(),
                    mode,
                    default_features: false,
                    outcome: outcome.clone(),
                    duration_ms: 1,
                    checked_at: format!("{date}T04:30:00Z"),
                });
            }
        }
        ResultsFile {
            format: 1,
            date: date.into(),
            versions_picked_at: format!("{date}T04:17:00Z"),
            toolchains: toolchains.iter().map(|t| (*t).to_owned()).collect(),
            targets: TARGETS.iter().map(|t| (*t).to_owned()).collect(),
            crates: vec![PinnedCrate {
                name: "heapless".into(),
                version: version.into(),
                declared_rust_version: None,
                group: "Collections".into(),
                releases_for_older_toolchains: Vec::new(),
            }],
            expected_checks: 0,
            summary: BTreeMap::new(),
            missing: Vec::new(),
            results,
        }
    }

    fn error() -> Outcome {
        Outcome::CompileError {
            first_error: "error[E0658]: x".into(),
        }
    }

    #[test]
    fn regressions_fixes_and_new_releases_are_found() {
        let previous = run(
            "2026-12-07",
            "0.9.1",
            &["1.92", "1.88"],
            &[
                (TARGETS[0], "1.92", Outcome::Pass),
                (TARGETS[0], "1.88", error()),
                (TARGETS[1], "1.92", Outcome::Pass),
                (TARGETS[1], "1.88", Outcome::Pass),
            ],
        );
        let current = run(
            "2026-12-14",
            "0.9.2",
            &["1.92", "1.88"],
            &[
                (TARGETS[0], "1.92", error()),
                (TARGETS[0], "1.88", Outcome::Pass),
                (TARGETS[1], "1.92", Outcome::Pass),
                (TARGETS[1], "1.88", Outcome::Pass),
            ],
        );
        let comparison = compare(&previous, &current);
        assert_eq!(comparison.previous_date, "2026-12-07");
        assert_eq!(
            comparison.newly_failing,
            [CellChange {
                crate_name: "heapless".into(),
                target: TARGETS[0].into(),
                toolchain: "1.92".into(),
                before: Verdict::Builds,
                after: Verdict::Fails,
            }]
        );
        assert_eq!(comparison.newly_building.len(), 1);
        assert_eq!(comparison.newly_building[0].toolchain, "1.88");
        assert_eq!(
            comparison.new_versions,
            [VersionChange {
                crate_name: "heapless".into(),
                before: "0.9.1".into(),
                after: "0.9.2".into(),
            }]
        );
        assert_eq!(comparison.previous_version("heapless"), Some("0.9.1"));
        assert_eq!(comparison.previous_version("serde"), None);
    }

    #[test]
    fn open_cells_are_not_changes() {
        let previous = run(
            "2026-12-07",
            "0.9.1",
            &["1.88"],
            &[(TARGETS[0], "1.88", Outcome::Pass)],
        );
        // A timeout now, and no result at all on the other target.
        let current = run(
            "2026-12-14",
            "0.9.1",
            &["1.88"],
            &[(TARGETS[0], "1.88", Outcome::Timeout { seconds: 600 })],
        );
        let comparison = compare(&previous, &current);
        assert!(comparison.newly_failing.is_empty(), "{comparison:?}");
        assert!(comparison.newly_building.is_empty(), "{comparison:?}");
        assert!(comparison.new_versions.is_empty(), "{comparison:?}");
    }

    #[test]
    fn toolchains_in_only_one_run_are_left_out() {
        // The toolchain list moved on: 1.100 is new, 1.84 was dropped.
        let previous = run(
            "2026-12-07",
            "0.9.1",
            &["1.96", "1.84"],
            &[
                (TARGETS[0], "1.84", error()),
                (TARGETS[0], "1.96", Outcome::Pass),
            ],
        );
        let current = run(
            "2026-12-14",
            "0.9.1",
            &["1.100", "1.96"],
            &[
                (TARGETS[0], "1.100", error()),
                (TARGETS[0], "1.96", Outcome::Pass),
            ],
        );
        let comparison = compare(&previous, &current);
        assert!(comparison.newly_failing.is_empty(), "{comparison:?}");
        assert!(comparison.newly_building.is_empty(), "{comparison:?}");
    }

    #[test]
    fn a_crate_new_to_the_list_is_not_a_change() {
        let previous = run(
            "2026-12-07",
            "0.9.1",
            &["1.88"],
            &[(TARGETS[0], "1.88", error())],
        );
        let mut current = run(
            "2026-12-14",
            "0.9.1",
            &["1.88"],
            &[(TARGETS[0], "1.88", Outcome::Pass)],
        );
        for result in &mut current.results {
            result.crate_name = "serde".into();
        }
        current.crates[0].name = "serde".into();
        let comparison = compare(&previous, &current);
        assert!(comparison.newly_building.is_empty(), "{comparison:?}");
    }
}
