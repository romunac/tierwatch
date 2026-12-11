//! One build check: the probe crate tierwatch generates, and how the output
//! of rustup and Cargo becomes an [`Outcome`].
//!
//! A build check of crate `C` at version `V` creates a tiny library crate
//! that depends on exactly `C = "=V"`, picks its dependency versions with the
//! newest Cargo, then runs `cargo +<toolchain> check --locked` for the target.
//! Everything here is pure text in and text out; the binary runs the
//! commands.

use std::fmt;
use std::str::FromStr;

use semver::Version;

use crate::index::CrateName;
use crate::toolchain::RustVersion;
use crate::{Outcome, ResolveMode};

/// Package name of the generated probe crate.
pub const PROBE_PACKAGE: &str = "tierwatch-probe";

/// `src/lib.rs` of the probe crate.
///
/// `#![no_std]` lets the same probe build for bare-metal targets, and it
/// does not stop a dependency from using `std` where the target has it.
pub const PROBE_LIB_RS: &str = "#![no_std]\n";

/// A target triple, such as `thumbv7em-none-eabihf`.
///
/// Only the shape is checked here; whether a toolchain knows the target is
/// for rustup to say.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TargetTriple(String);

impl TargetTriple {
    /// The triple as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// True for bare-metal targets, whose OS part is `none`, such as
    /// `thumbv7em-none-eabihf` and `riscv32imc-unknown-none-elf`.
    #[must_use]
    pub fn is_bare_metal(&self) -> bool {
        self.0.split('-').skip(1).any(|part| part == "none")
    }
}

impl fmt::Display for TargetTriple {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a string is not a target triple.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseTripleError {
    input: String,
}

impl fmt::Display for ParseTripleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{}` is not a target triple; expected lowercase parts joined by `-`, such as `thumbv7em-none-eabihf`",
            self.input
        )
    }
}

impl std::error::Error for ParseTripleError {}

impl FromStr for TargetTriple {
    type Err = ParseTripleError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let part_ok = |part: &str| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
        };
        let parts: Vec<&str> = input.split('-').collect();
        if parts.len() >= 2 && parts.iter().all(|part| part_ok(part)) {
            Ok(TargetTriple(input.to_owned()))
        } else {
            Err(ParseTripleError {
                input: input.to_owned(),
            })
        }
    }
}

/// Everything that defines one build check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeSpec {
    /// The crate under test.
    pub crate_name: CrateName,
    /// Its exact version.
    pub crate_version: Version,
    /// The toolchain that runs `cargo check`.
    pub toolchain: RustVersion,
    /// The target to check for.
    pub target: TargetTriple,
    /// How dependency versions are picked.
    pub mode: ResolveMode,
    /// Whether the crate's default features are on.
    pub default_features: bool,
}

impl ProbeSpec {
    /// The default for `default_features`: off on bare metal, where default
    /// features often pull in `std`, and on everywhere else.
    #[must_use]
    pub fn default_features_for(target: &TargetTriple) -> bool {
        !target.is_bare_metal()
    }

    /// The probe crate's `Cargo.toml`.
    ///
    /// `rust-version` is the toolchain under test, so Cargo's
    /// Rust-version-aware resolver aims for it, and so Cargo writes a
    /// lockfile that this toolchain can read. The empty `[workspace]` keeps
    /// the probe out of any workspace above its directory.
    #[must_use]
    pub fn manifest(&self) -> String {
        format!(
            "[package]\n\
             name = \"{PROBE_PACKAGE}\"\n\
             version = \"0.0.0\"\n\
             edition = \"2021\"\n\
             rust-version = \"{toolchain}\"\n\
             publish = false\n\
             \n\
             [dependencies]\n\
             {name} = {{ version = \"={version}\", default-features = {default_features} }}\n\
             \n\
             [workspace]\n",
            toolchain = self.toolchain,
            name = self.crate_name,
            version = self.crate_version,
            default_features = self.default_features,
        )
    }

    /// The probe crate's `.cargo/config.toml`, which sets the resolve mode.
    #[must_use]
    pub fn cargo_config(&self) -> String {
        format!(
            "[resolver]\nincompatible-rust-versions = \"{}\"\n",
            self.mode.cargo_config_value()
        )
    }
}

/// What a failed `rustup target add` means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetInstallFailure {
    /// The toolchain itself is missing. The probe cannot run, and no result
    /// should be recorded.
    ToolchainMissing,
    /// The target or its prebuilt standard library is not available.
    Outcome(Outcome),
}

/// rustup's wording for a target the toolchain does not know, a target
/// without prebuilt artifacts, and (in older rustup) a missing rust-std.
const UNAVAILABLE_MARKERS: [&str; 3] = [
    "does not support target",
    "no prebuilt artifacts available",
    "is unavailable",
];

/// Reads the error output of `rustup target add --toolchain T TARGET`.
#[must_use]
pub fn classify_target_install(stderr: &str) -> TargetInstallFailure {
    if stderr.contains("is not installed") {
        return TargetInstallFailure::ToolchainMissing;
    }
    if UNAVAILABLE_MARKERS
        .iter()
        .any(|marker| stderr.contains(marker))
    {
        return TargetInstallFailure::Outcome(Outcome::TargetUnavailable);
    }
    TargetInstallFailure::Outcome(Outcome::InfraError {
        message: format!("rustup target add failed: {}", first_error_line(stderr)),
    })
}

/// Cargo's messages when it cannot find a set of versions that fit.
const RESOLVE_MARKERS: [&str; 4] = [
    "failed to select a version",
    "no matching package named",
    "candidate versions found which didn't match",
    "cyclic package dependency",
];

/// Messages about the network, the disk or a broken lockfile: never the
/// crate's fault.
const INFRA_MARKERS: [&str; 9] = [
    "failed to download",
    "spurious network error",
    "Couldn't connect to server",
    "Could not resolve host",
    "failed to query replaced source",
    "Unable to update registry",
    "No space left on device",
    "failed to parse lock file",
    "--locked was passed",
];

/// Reads the error output of the probe's `cargo generate-lockfile`.
#[must_use]
pub fn classify_lockfile_failure(stderr: &str) -> Outcome {
    let is_resolve = RESOLVE_MARKERS.iter().any(|m| stderr.contains(m));
    let is_infra = INFRA_MARKERS.iter().any(|m| stderr.contains(m));
    if is_resolve && !is_infra {
        Outcome::ResolveError {
            message: first_error_line(stderr),
        }
    } else {
        Outcome::InfraError {
            message: format!(
                "cargo generate-lockfile failed: {}",
                first_error_line(stderr)
            ),
        }
    }
}

/// Reads the error output of a failed `cargo check`.
///
/// The order matters:
///
/// 1. A missing `core` means the target's standard library is not
///    installed for this toolchain.
/// 2. A manifest the old Cargo cannot parse is a real incompatibility of the
///    crate graph with this toolchain, even though Cargo reports it while
///    downloading.
/// 3. Network, disk and lockfile trouble is never the crate's fault.
/// 4. Otherwise the first rustc error is the result.
#[must_use]
pub fn classify_check_failure(stderr: &str) -> Outcome {
    if stderr.contains("can't find crate for `core`") {
        return Outcome::TargetUnavailable;
    }
    if let Some(first_error) = manifest_parse_error(stderr) {
        return Outcome::CompileError { first_error };
    }
    if INFRA_MARKERS.iter().any(|m| stderr.contains(m)) {
        return Outcome::InfraError {
            message: format!("cargo check failed: {}", first_error_line(stderr)),
        };
    }
    match first_compiler_error(stderr) {
        Some(first_error) => Outcome::CompileError { first_error },
        None => Outcome::InfraError {
            message: format!(
                "cargo check failed without a compiler error: {}",
                first_error_line(stderr)
            ),
        },
    }
}

/// For "failed to parse manifest at `<path>/heapless-0.9.4/Cargo.toml`",
/// returns `error: failed to parse manifest of heapless-0.9.4: <last cause>`.
///
/// The path names the runner's home directory, which does not belong in
/// published results, so only the package directory is kept.
fn manifest_parse_error(stderr: &str) -> Option<String> {
    // Cargo prints this as the error itself, or under "failed to download"
    // once the crate's source is in its cache.
    let line = stderr
        .lines()
        .find(|line| line.contains("failed to parse manifest at"))?;
    let package = line
        .split('`')
        .nth(1)
        .and_then(|path| path.rsplit('/').nth(1))
        .unwrap_or("a dependency");
    let cause = last_cause(stderr).unwrap_or("no cause given");
    Some(format!(
        "error: failed to parse manifest of {package}: {cause}"
    ))
}

/// The last line under Cargo's final `Caused by:`, which is the most
/// specific reason.
fn last_cause(stderr: &str) -> Option<&str> {
    let mut lines = stderr.lines().rev();
    lines
        .by_ref()
        .map(str::trim)
        .find(|line| !line.is_empty() && *line != "Caused by:")
}

/// The first `error[...]` line, or the first `error:` line that is not one
/// of Cargo's summaries.
fn first_compiler_error(stderr: &str) -> Option<String> {
    let is_summary = |line: &str| {
        line.starts_with("error: could not compile") || line.starts_with("error: aborting due to")
    };
    stderr
        .lines()
        .find(|line| line.starts_with("error["))
        .or_else(|| {
            stderr
                .lines()
                .find(|line| line.starts_with("error:") && !is_summary(line))
        })
        .map(|line| line.trim_end().to_owned())
}

/// The first line that starts with `error`, or the first non-empty line.
fn first_error_line(stderr: &str) -> String {
    stderr
        .lines()
        .find(|line| line.starts_with("error"))
        .or_else(|| stderr.lines().find(|line| !line.trim().is_empty()))
        .map_or_else(|| "no output".to_owned(), |line| line.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real outputs, saved on 2026-12-11 with rustup 1.29.3, cargo 1.97 (for
    // the lockfile) and cargo 1.78 (for the check). Home directories are
    // kept as Cargo printed them, because the classifier must cope with them.

    const CHECK_COMPILE_ERROR: &str = "\
    Checking hash32 v0.3.1
error[E0658]: mutable references are not allowed in constant functions
   --> /root/.cargo/registry/src/index.crates.io-6f17d22bba15001f/heapless-0.9.1/src/spsc.rs:494:30
    |
494 |     pub const fn split_const(&mut self) -> (Producer<'_, T>, Consumer<'_, T>) {
    |                              ^^^^^^^^^

Some errors have detailed explanations: E0223, E0599, E0658.
For more information about an error, try `rustc --explain E0223`.
error: could not compile `heapless` (lib) due to 29 previous errors
";

    const CHECK_NEWER_MANIFEST: &str = "\
    Updating crates.io index
 Downloading crates ...
  Downloaded heapless v0.9.4
error: failed to parse manifest at `/root/.cargo/registry/src/index.crates.io-6f17d22bba15001f/heapless-0.9.4/Cargo.toml`

Caused by:
  unsupported `cargo` in `[lints]`, must be one of rust, clippy, rustdoc
";

    // The same check once heapless 0.9.4 is in Cargo's cache.
    const CHECK_NEWER_MANIFEST_CACHED: &str = "\
error: failed to download `heapless v0.9.4`

Caused by:
  unable to get packages from source

Caused by:
  failed to parse manifest at `/root/.cargo/registry/src/index.crates.io-6f17d22bba15001f/heapless-0.9.4/Cargo.toml`

Caused by:
  unsupported `cargo` in `[lints]`, must be one of rust, clippy, rustdoc
";

    const CHECK_NO_CORE: &str = "\
   Compiling heapless v0.8.0
error[E0463]: can't find crate for `core`
  |
  = note: the `thumbv6m-none-eabi` target may not be installed
  = help: consider downloading the target with `rustup target add thumbv6m-none-eabi`

error: could not compile `stable_deref_trait` (lib) due to 1 previous error
";

    const CHECK_NETWORK: &str = "\
    Updating crates.io index
 Downloading crates ...
error: failed to download from `https://static.crates.io/crates/byteorder/1.5.1/download`

Caused by:
  [7] Couldn't connect to server (Failed to connect to 127.0.0.1 port 9 after 0 ms: Couldn't connect to server)
";

    const LOCKFILE_NO_VERSION: &str = "\
    Updating crates.io index
error: failed to select a version for the requirement `heapless = \"=9.9.9\"`
candidate versions found which didn't match: 0.9.4, 0.9.3, 0.9.2, ...
location searched: crates.io index
required by package `tierwatch-probe v0.0.0 (/tmp/scratch/p)`
";

    const RUSTUP_NO_ARTIFACTS: &str = "\
error: toolchain '1.78-x86_64-unknown-linux-gnu' has no prebuilt artifacts available for target 'aarch64-unknown-qnx'
note: this may happen to a low-tier target as per https://doc.rust-lang.org/nightly/rustc/platform-support.html
";

    const RUSTUP_UNKNOWN_TARGET: &str = "\
error: toolchain '1.78-x86_64-unknown-linux-gnu' does not support target 'bogus-target'
note: you can see a list of supported targets with `rustc --print=target-list`
";

    const RUSTUP_NO_TOOLCHAIN: &str = "\
error: toolchain '1.77-x86_64-unknown-linux-gnu' is not installed
help: run `rustup toolchain install 1.77-x86_64-unknown-linux-gnu` to install it
";

    fn spec(target: &str, mode: ResolveMode) -> ProbeSpec {
        let target: TargetTriple = target.parse().unwrap();
        ProbeSpec {
            crate_name: "heapless".parse().unwrap(),
            crate_version: Version::new(0, 8, 0),
            toolchain: "1.78".parse().unwrap(),
            default_features: ProbeSpec::default_features_for(&target),
            target,
            mode,
        }
    }

    #[test]
    fn triples_are_checked() {
        for good in [
            "thumbv7em-none-eabihf",
            "thumbv8m.main-none-eabihf",
            "x86_64-unknown-linux-gnu",
        ] {
            assert!(good.parse::<TargetTriple>().is_ok(), "{good}");
        }
        for bad in [
            "",
            "thumbv7em",
            "Thumbv7em-none",
            "a--b",
            "a-b c",
            "a-b\"",
            "-a",
        ] {
            assert!(bad.parse::<TargetTriple>().is_err(), "accepted `{bad}`");
        }
    }

    #[test]
    fn bare_metal_targets_turn_default_features_off() {
        for (triple, bare) in [
            ("thumbv7em-none-eabihf", true),
            ("riscv32imc-unknown-none-elf", true),
            ("aarch64-unknown-none", true),
            ("armv7r-none-eabihf", true),
            ("x86_64-unknown-linux-gnu", false),
            ("aarch64-unknown-qnx", false),
        ] {
            let target: TargetTriple = triple.parse().unwrap();
            assert_eq!(target.is_bare_metal(), bare, "{triple}");
            assert_eq!(ProbeSpec::default_features_for(&target), !bare, "{triple}");
        }
    }

    #[test]
    fn manifest_pins_the_crate_and_the_toolchain() {
        let manifest = spec("thumbv7em-none-eabihf", ResolveMode::MsrvAware).manifest();
        assert_eq!(
            manifest,
            "[package]\n\
             name = \"tierwatch-probe\"\n\
             version = \"0.0.0\"\n\
             edition = \"2021\"\n\
             rust-version = \"1.78\"\n\
             publish = false\n\
             \n\
             [dependencies]\n\
             heapless = { version = \"=0.8.0\", default-features = false }\n\
             \n\
             [workspace]\n"
        );
    }

    #[test]
    fn cargo_config_sets_the_resolve_mode() {
        assert_eq!(
            spec("thumbv7em-none-eabihf", ResolveMode::MsrvAware).cargo_config(),
            "[resolver]\nincompatible-rust-versions = \"fallback\"\n"
        );
        assert_eq!(
            spec("x86_64-unknown-linux-gnu", ResolveMode::Latest).cargo_config(),
            "[resolver]\nincompatible-rust-versions = \"allow\"\n"
        );
    }

    #[test]
    fn rustup_failures_are_classified() {
        assert_eq!(
            classify_target_install(RUSTUP_NO_ARTIFACTS),
            TargetInstallFailure::Outcome(Outcome::TargetUnavailable)
        );
        assert_eq!(
            classify_target_install(RUSTUP_UNKNOWN_TARGET),
            TargetInstallFailure::Outcome(Outcome::TargetUnavailable)
        );
        assert_eq!(
            classify_target_install(RUSTUP_NO_TOOLCHAIN),
            TargetInstallFailure::ToolchainMissing
        );
        assert_eq!(
            classify_target_install("error: could not download file\n"),
            TargetInstallFailure::Outcome(Outcome::InfraError {
                message: "rustup target add failed: error: could not download file".into()
            })
        );
    }

    #[test]
    fn unresolvable_versions_blame_the_crate() {
        assert_eq!(
            classify_lockfile_failure(LOCKFILE_NO_VERSION),
            Outcome::ResolveError {
                message:
                    "error: failed to select a version for the requirement `heapless = \"=9.9.9\"`"
                        .into()
            }
        );
    }

    #[test]
    fn network_trouble_while_resolving_is_infra() {
        let outcome = classify_lockfile_failure(
            "error: failed to select a version\nCaused by:\n  spurious network error (3 tries remaining)\n",
        );
        assert!(matches!(outcome, Outcome::InfraError { .. }), "{outcome:?}");
        assert!(!outcome.blames_crate());
    }

    #[test]
    fn compile_errors_keep_the_first_rustc_error() {
        assert_eq!(
            classify_check_failure(CHECK_COMPILE_ERROR),
            Outcome::CompileError {
                first_error:
                    "error[E0658]: mutable references are not allowed in constant functions".into()
            }
        );
    }

    #[test]
    fn plain_error_lines_count_when_there_is_no_code() {
        let stderr = "error: linking with `cc` failed\nerror: could not compile `x`\n";
        assert_eq!(
            classify_check_failure(stderr),
            Outcome::CompileError {
                first_error: "error: linking with `cc` failed".into()
            }
        );
    }

    #[test]
    fn a_manifest_old_cargo_cannot_read_blames_the_crate() {
        let expected = Outcome::CompileError {
            first_error: "error: failed to parse manifest of heapless-0.9.4: \
                          unsupported `cargo` in `[lints]`, must be one of rust, clippy, rustdoc"
                .into(),
        };
        assert_eq!(classify_check_failure(CHECK_NEWER_MANIFEST), expected);
        assert_eq!(
            classify_check_failure(CHECK_NEWER_MANIFEST_CACHED),
            expected
        );
    }

    #[test]
    fn missing_core_means_the_target_is_unavailable() {
        assert_eq!(
            classify_check_failure(CHECK_NO_CORE),
            Outcome::TargetUnavailable
        );
    }

    #[test]
    fn download_failures_are_infra() {
        let outcome = classify_check_failure(CHECK_NETWORK);
        assert_eq!(
            outcome,
            Outcome::InfraError {
                message: "cargo check failed: error: failed to download from \
                          `https://static.crates.io/crates/byteorder/1.5.1/download`"
                    .into()
            }
        );
    }

    #[test]
    fn failure_without_any_error_line_is_infra() {
        let outcome = classify_check_failure("Killed\n");
        assert_eq!(
            outcome,
            Outcome::InfraError {
                message: "cargo check failed without a compiler error: Killed".into()
            }
        );
        let outcome = classify_check_failure("");
        assert_eq!(
            outcome,
            Outcome::InfraError {
                message: "cargo check failed without a compiler error: no output".into()
            }
        );
    }
}
