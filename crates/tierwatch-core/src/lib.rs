//! Core data types for tierwatch.
//!
//! This crate has no I/O on purpose: it only describes targets, build-check
//! results and the rules for reading them. The `tierwatch` binary does the
//! process spawning, HTTP and file writing, so everything here is easy to
//! unit test.
//!
//! Every type derives `Serialize` and `Deserialize` because the results are
//! published as JSON for anyone to reuse. The JSON shape is part of the
//! public interface, so the tests below pin it down exactly.

use serde::{Deserialize, Serialize};

pub mod catalog;
pub mod compare;
pub mod crate_list;
pub mod diagnose;
pub mod history;
pub mod index;
pub mod lock_report;
pub mod matrix;
pub mod probe;
pub mod site;
pub mod timestamp;
pub mod toolchain;

/// One compilation target, as rustc describes it in its target spec metadata.
///
/// Every field except `triple` is optional because rustc leaves metadata
/// blank for some targets. A missing value means "unknown", never a guess.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetInfo {
    /// Target triple, for example `thumbv7em-none-eabihf`.
    pub triple: String,
    /// Support tier: 1, 2 or 3.
    pub tier: Option<u8>,
    /// Whether the standard library is available, or only `core`/`alloc`.
    pub std: Option<bool>,
    /// Whether rustc and cargo themselves ship for this target.
    pub host_tools: Option<bool>,
    /// Human-readable description from rustc.
    pub description: Option<String>,
    /// Which parts of the standard library the target supports.
    ///
    /// rustc reports this in its metadata although the published docs for
    /// the metadata leave it out, so it may change or disappear.
    pub standard_library_support: Option<LibrarySupport>,
}

impl TargetInfo {
    /// A target that rustc gave no metadata for.
    #[must_use]
    pub fn unknown(triple: impl Into<String>) -> Self {
        TargetInfo {
            triple: triple.into(),
            tier: None,
            std: None,
            host_tools: None,
            description: None,
            standard_library_support: None,
        }
    }
}

/// The standard library crates a target supports, such as
/// `["core", "alloc"]`, as rustc lists them.
///
/// The names stay plain strings because the source is unstable: a new name
/// from rustc must not make the whole catalog fail to parse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibrarySupport {
    /// Crates available without extra configuration.
    pub default: Vec<String>,
    /// Every crate the target can support.
    pub supported: Vec<String>,
}

/// How Cargo picks dependency versions for a build check.
///
/// `#[serde(rename_all = "kebab-case")]` turns `MsrvAware` into
/// `"msrv-aware"` in JSON, which matches the CLI flag spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResolveMode {
    /// Newest dependency versions, ignoring their declared `rust-version`
    /// (Cargo's `incompatible-rust-versions = "allow"`).
    Latest,
    /// Dependency versions that declare support for the toolchain under
    /// test (Cargo's `incompatible-rust-versions = "fallback"`).
    MsrvAware,
}

impl ResolveMode {
    /// Both modes, in the order results are shown.
    pub const ALL: [ResolveMode; 2] = [ResolveMode::Latest, ResolveMode::MsrvAware];

    /// The value for `[resolver] incompatible-rust-versions` in the probe
    /// crate's `.cargo/config.toml`.
    #[must_use]
    pub fn cargo_config_value(self) -> &'static str {
        match self {
            ResolveMode::Latest => "allow",
            ResolveMode::MsrvAware => "fallback",
        }
    }
}

/// The result of one `cargo check` of one crate for one target on one
/// toolchain.
///
/// `#[serde(tag = "status")]` makes an "internally tagged" enum: the variant
/// name goes in a `status` field next to the variant's own fields, so every
/// result reads on its own, for example
/// `{"status":"timeout","seconds":600}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum Outcome {
    /// The crate compiled.
    Pass,
    /// rustc reported an error; `first_error` is the first `error[` line.
    CompileError {
        /// First line of the compiler output that starts with `error`.
        first_error: String,
    },
    /// Cargo could not pick a set of dependency versions.
    ResolveError {
        /// Cargo's message, trimmed to its first line.
        message: String,
    },
    /// rust-std for this target could not be installed on this toolchain.
    TargetUnavailable,
    /// The check ran longer than the limit and was stopped.
    Timeout {
        /// The limit that was hit, in seconds.
        seconds: u64,
    },
    /// Something went wrong around the build (network, disk, runner).
    // Kept apart from crate failures so a flaky runner never blames a crate.
    InfraError {
        /// What went wrong, for the maintainers of tierwatch.
        message: String,
    },
}

impl Outcome {
    /// True when the result says something about the crate itself, as
    /// opposed to the target, the toolchain or the CI runner.
    ///
    /// The site uses this to decide what counts against a crate.
    #[must_use]
    pub fn blames_crate(&self) -> bool {
        // `matches!` is shorthand for a `match` that returns true for the
        // listed patterns and false for everything else.
        matches!(
            self,
            Outcome::CompileError { .. } | Outcome::ResolveError { .. }
        )
    }

    /// True only for [`Outcome::Pass`].
    #[must_use]
    pub fn is_pass(&self) -> bool {
        matches!(self, Outcome::Pass)
    }

    /// The `status` value of this outcome in JSON, such as `compile-error`.
    #[must_use]
    pub fn status(&self) -> &'static str {
        match self {
            Outcome::Pass => "pass",
            Outcome::CompileError { .. } => "compile-error",
            Outcome::ResolveError { .. } => "resolve-error",
            Outcome::TargetUnavailable => "target-unavailable",
            Outcome::Timeout { .. } => "timeout",
            Outcome::InfraError { .. } => "infra-error",
        }
    }
}

/// One build check, with everything needed to reproduce it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeResult {
    /// Crate name on crates.io.
    pub crate_name: String,
    /// Exact crate version that was checked.
    pub crate_version: String,
    /// The crate's declared `rust-version`, if it has one.
    pub declared_rust_version: Option<String>,
    /// Toolchain under test, for example `1.78`.
    pub toolchain: String,
    /// Target triple under test.
    pub target: String,
    /// How dependency versions were picked.
    pub mode: ResolveMode,
    /// Whether the crate's default features were on.
    pub default_features: bool,
    /// What happened.
    pub outcome: Outcome,
    /// Wall-clock time of the check, in milliseconds.
    pub duration_ms: u64,
    /// RFC 3339 timestamp, set by the runner.
    pub checked_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_round_trips_through_json() {
        let original = Outcome::CompileError {
            first_error: "error[E0433]: failed to resolve".into(),
        };
        let json = serde_json::to_string(&original).unwrap();
        assert_eq!(
            json,
            r#"{"status":"compile-error","first_error":"error[E0433]: failed to resolve"}"#
        );
        let back: Outcome = serde_json::from_str(&json).unwrap();
        assert_eq!(back, original);
    }

    #[test]
    fn unit_outcome_is_just_a_status() {
        let json = serde_json::to_string(&Outcome::Pass).unwrap();
        assert_eq!(json, r#"{"status":"pass"}"#);
        let json = serde_json::to_string(&Outcome::TargetUnavailable).unwrap();
        assert_eq!(json, r#"{"status":"target-unavailable"}"#);
    }

    #[test]
    fn unknown_status_is_rejected() {
        let result: Result<Outcome, _> = serde_json::from_str(r#"{"status":"maybe"}"#);
        assert!(result.is_err());
    }

    #[test]
    fn only_compile_and_resolve_errors_blame_the_crate() {
        let cases = [
            (Outcome::Pass, false),
            (
                Outcome::CompileError {
                    first_error: String::new(),
                },
                true,
            ),
            (
                Outcome::ResolveError {
                    message: String::new(),
                },
                true,
            ),
            (Outcome::TargetUnavailable, false),
            (Outcome::Timeout { seconds: 600 }, false),
            (
                Outcome::InfraError {
                    message: String::new(),
                },
                false,
            ),
        ];
        for (outcome, expected) in cases {
            assert_eq!(outcome.blames_crate(), expected, "{outcome:?}");
        }
    }

    #[test]
    fn status_matches_the_json_tag() {
        for outcome in [
            Outcome::Pass,
            Outcome::CompileError {
                first_error: String::new(),
            },
            Outcome::ResolveError {
                message: String::new(),
            },
            Outcome::TargetUnavailable,
            Outcome::Timeout { seconds: 1 },
            Outcome::InfraError {
                message: String::new(),
            },
        ] {
            let json = serde_json::to_value(&outcome).unwrap();
            assert_eq!(json["status"], outcome.status(), "{outcome:?}");
        }
    }

    #[test]
    fn resolve_mode_matches_cli_and_cargo_spelling() {
        assert_eq!(
            serde_json::to_string(&ResolveMode::MsrvAware).unwrap(),
            r#""msrv-aware""#
        );
        assert_eq!(ResolveMode::Latest.cargo_config_value(), "allow");
        assert_eq!(ResolveMode::MsrvAware.cargo_config_value(), "fallback");
    }

    #[test]
    fn target_info_accepts_missing_metadata() {
        // serde fills a missing `Option` field with `None`, which is how
        // rustc's blank metadata becomes "unknown".
        let info: TargetInfo = serde_json::from_str(r#"{"triple":"thumbv6m-none-eabi"}"#).unwrap();
        assert_eq!(info.triple, "thumbv6m-none-eabi");
        assert_eq!(info.tier, None);
        assert_eq!(info.std, None);
        assert_eq!(info.host_tools, None);
        assert_eq!(info.description, None);
        assert_eq!(info.standard_library_support, None);
        assert_eq!(info, TargetInfo::unknown("thumbv6m-none-eabi"));
    }

    #[test]
    fn probe_result_round_trips_through_json() {
        let original = ProbeResult {
            crate_name: "heapless".into(),
            crate_version: "0.8.0".into(),
            declared_rust_version: None,
            toolchain: "1.78".into(),
            target: "thumbv7em-none-eabihf".into(),
            mode: ResolveMode::MsrvAware,
            default_features: false,
            outcome: Outcome::Pass,
            duration_ms: 4_210,
            checked_at: "2026-12-10T22:00:00Z".into(),
        };
        let json = serde_json::to_string(&original).unwrap();
        let back: ProbeResult = serde_json::from_str(&json).unwrap();
        assert_eq!(back, original);
    }
}
