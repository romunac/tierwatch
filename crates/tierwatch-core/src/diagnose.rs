//! Likely causes of failed build checks, in plain words.
//!
//! A failed check stores only the first compiler error. Most failures in
//! practice fall into a handful of patterns (a crate that needs a newer
//! compiler, a target without atomic compare-and-swap, a manifest the old
//! Cargo cannot read), and naming the pattern saves every reader from
//! decoding the same error. The patterns match text, so a cause is a hint
//! for the reader, never a verdict: the site always shows the error itself
//! next to it.

use crate::toolchain::RustVersion;
use crate::{Outcome, ProbeResult};

/// What a failed check most likely ran into, read from its first error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cause {
    /// The target has no atomic compare-and-swap instructions (or no atomics
    /// of some width), and the crate or a dependency uses them.
    NoAtomicCas,
    /// The code uses a language or library feature that this compiler has
    /// not stabilised yet.
    UnstableFeature,
    /// This Cargo cannot read the `Cargo.toml` of the crate or of one of its
    /// dependencies, usually because it uses a newer manifest feature.
    ManifestTooNew,
    /// Cargo found no set of dependency versions that fit.
    NoDependencyVersions,
    /// None of the known patterns matched.
    Unrecognised,
}

/// Atomic methods that need compare-and-swap. On targets without it, such as
/// `thumbv6m-none-eabi` and `riscv32imc-unknown-none-elf`, `core` leaves them
/// out, so rustc reports them as missing methods.
const CAS_METHODS: [&str; 12] = [
    "fetch_add",
    "fetch_sub",
    "fetch_and",
    "fetch_nand",
    "fetch_or",
    "fetch_xor",
    "fetch_max",
    "fetch_min",
    "fetch_update",
    "compare_exchange",
    "compare_exchange_weak",
    "swap",
];

impl Cause {
    /// Reads the likely cause from a failed outcome. Returns `None` for an
    /// outcome that does not count against the crate.
    #[must_use]
    pub fn of(outcome: &Outcome) -> Option<Self> {
        match outcome {
            Outcome::CompileError { first_error } => Some(Self::of_compile_error(first_error)),
            Outcome::ResolveError { .. } => Some(Cause::NoDependencyVersions),
            Outcome::Pass
            | Outcome::TargetUnavailable
            | Outcome::Timeout { .. }
            | Outcome::InfraError { .. } => None,
        }
    }

    fn of_compile_error(first_error: &str) -> Self {
        if is_missing_atomic(first_error) {
            Cause::NoAtomicCas
        } else if first_error.starts_with("error: failed to parse manifest") {
            Cause::ManifestTooNew
        } else if first_error.starts_with("error[E0658]")
            || first_error.starts_with("error[E0554]")
            || first_error.contains("is currently unstable")
        {
            Cause::UnstableFeature
        } else {
            Cause::Unrecognised
        }
    }

    /// A few words naming the cause, for a summary list.
    #[must_use]
    pub fn short_label(self) -> &'static str {
        match self {
            Cause::NoAtomicCas => "No atomic compare-and-swap on this target",
            Cause::UnstableFeature => "Uses a feature this compiler has not stabilised",
            Cause::ManifestTooNew => "This Cargo cannot read a manifest in the build",
            Cause::NoDependencyVersions => "No dependency versions fit",
            Cause::Unrecognised => "Other compile errors",
        }
    }

    /// One or two sentences for the reader, or `None` when no pattern
    /// matched and the error has to speak for itself.
    #[must_use]
    pub fn explanation(self) -> Option<&'static str> {
        match self {
            Cause::NoAtomicCas => Some(
                "This target has no atomic compare-and-swap instructions, and the crate or one \
                 of its dependencies uses them. Some crates offer a feature that uses the \
                 portable-atomic crate on such targets; see the crate’s documentation.",
            ),
            Cause::UnstableFeature => Some(
                "The code uses a language or library feature that this compiler has not \
                 stabilised yet; it became stable in a later Rust release.",
            ),
            Cause::ManifestTooNew => Some(
                "This toolchain’s Cargo cannot read a Cargo.toml in the build, usually because \
                 it uses a manifest feature added in a later Rust release.",
            ),
            Cause::NoDependencyVersions => Some(
                "Cargo found no set of dependency versions that fit this compiler and the \
                 crate’s requirements.",
            ),
            Cause::Unrecognised => None,
        }
    }
}

fn is_missing_atomic(first_error: &str) -> bool {
    let missing_method = first_error.starts_with("error[E0599]")
        && first_error.contains("Atomic")
        && CAS_METHODS
            .iter()
            .any(|method| first_error.contains(&format!("no method named `{method}`")));
    // Targets without atomics of some width also lack the matching types,
    // and `alloc::sync` (Arc) is left out where there is no compare-and-swap.
    let missing_type = (first_error.starts_with("error[E0432]")
        || first_error.starts_with("error[E0412]"))
        && (first_error.contains("sync::atomic::Atomic") || first_error.contains("alloc::sync"));
    missing_method || missing_type
}

/// A failed check's likely cause, with what the crate itself declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Diagnosis {
    /// What the first error points to.
    pub cause: Cause,
    /// The crate's declared `rust-version` when it is newer than the
    /// toolchain under test, which makes a failure expected.
    pub declared_newer: Option<RustVersion>,
}

impl Diagnosis {
    /// Diagnoses one check result. Returns `None` for a result that does
    /// not count against the crate.
    ///
    /// A declared `rust-version` or toolchain that does not parse as a Rust
    /// version is treated as "not newer", so a malformed value never claims
    /// a failure was expected.
    #[must_use]
    pub fn of(result: &ProbeResult) -> Option<Self> {
        let cause = Cause::of(&result.outcome)?;
        let declared_newer = result
            .declared_rust_version
            .as_deref()
            .and_then(|declared| declared.parse::<RustVersion>().ok())
            .filter(|declared| {
                result
                    .toolchain
                    .parse::<RustVersion>()
                    .is_ok_and(|toolchain| newer_than(*declared, toolchain))
            });
        Some(Diagnosis {
            cause,
            declared_newer,
        })
    }
}

/// True when `declared` needs a newer release than `toolchain`.
///
/// Only major and minor count: `1.85.1` is not newer than toolchain `1.85`,
/// which rustup reads as the newest 1.85 patch release.
pub(crate) fn newer_than(declared: RustVersion, toolchain: RustVersion) -> bool {
    declared.release() > toolchain.release()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ResolveMode;

    fn compile_error(text: &str) -> Outcome {
        Outcome::CompileError {
            first_error: text.to_owned(),
        }
    }

    fn result(outcome: Outcome, declared: Option<&str>, toolchain: &str) -> ProbeResult {
        ProbeResult {
            crate_name: "lock_api".into(),
            crate_version: "0.5.0".into(),
            declared_rust_version: declared.map(str::to_owned),
            toolchain: toolchain.into(),
            target: "thumbv6m-none-eabi".into(),
            mode: ResolveMode::Latest,
            default_features: false,
            outcome,
            duration_ms: 1,
            checked_at: "2026-12-11T21:00:00Z".into(),
        }
    }

    #[test]
    fn missing_atomic_methods_point_to_the_target() {
        // Both lines are from the run of 2026-12-11 on thumbv6m-none-eabi.
        for text in [
            "error[E0599]: no method named `fetch_add` found for struct `AtomicUsize` in the current scope",
            "error[E0599]: no method named `fetch_add` found for struct `Atomic<T>` in the current scope",
            "error[E0599]: no method named `compare_exchange` found for struct `AtomicPtr` in the current scope",
        ] {
            assert_eq!(
                Cause::of(&compile_error(text)),
                Some(Cause::NoAtomicCas),
                "{text}"
            );
        }
    }

    #[test]
    fn missing_atomic_types_point_to_the_target() {
        for text in [
            "error[E0432]: unresolved import `core::sync::atomic::AtomicU64`",
            "error[E0432]: unresolved import `alloc::sync`",
        ] {
            assert_eq!(
                Cause::of(&compile_error(text)),
                Some(Cause::NoAtomicCas),
                "{text}"
            );
        }
    }

    #[test]
    fn a_missing_method_on_another_type_is_not_about_atomics() {
        let text =
            "error[E0599]: no method named `swap` found for struct `Vec<u8>` in the current scope";
        assert_eq!(Cause::of(&compile_error(text)), Some(Cause::Unrecognised));
    }

    #[test]
    fn unstable_features_are_recognised() {
        for text in [
            "error[E0658]: use of unstable library feature `ptr_as_ref_unchecked`",
            "error[E0658]: the target feature `vaes` is currently unstable",
            "error[E0554]: `#![feature]` may not be used on the stable release channel",
        ] {
            assert_eq!(
                Cause::of(&compile_error(text)),
                Some(Cause::UnstableFeature),
                "{text}"
            );
        }
    }

    #[test]
    fn manifests_old_cargo_cannot_read_are_recognised() {
        let text =
            "error: failed to parse manifest of heapless-0.9.4: feature `edition2024` is required";
        assert_eq!(Cause::of(&compile_error(text)), Some(Cause::ManifestTooNew));
    }

    #[test]
    fn resolve_errors_mean_no_versions_fit() {
        let outcome = Outcome::ResolveError {
            message: "error: failed to select a version".into(),
        };
        assert_eq!(Cause::of(&outcome), Some(Cause::NoDependencyVersions));
    }

    #[test]
    fn outcomes_that_do_not_blame_the_crate_have_no_cause() {
        for outcome in [
            Outcome::Pass,
            Outcome::TargetUnavailable,
            Outcome::Timeout { seconds: 600 },
            Outcome::InfraError {
                message: "disk full".into(),
            },
        ] {
            assert_eq!(Cause::of(&outcome), None, "{outcome:?}");
        }
    }

    #[test]
    fn only_recognised_causes_have_an_explanation() {
        assert!(Cause::Unrecognised.explanation().is_none());
        for cause in [
            Cause::NoAtomicCas,
            Cause::UnstableFeature,
            Cause::ManifestTooNew,
            Cause::NoDependencyVersions,
        ] {
            assert!(cause.explanation().is_some(), "{cause:?}");
        }
    }

    #[test]
    fn a_declared_rust_version_newer_than_the_toolchain_is_reported() {
        let failed = compile_error("error[E0658]: use of unstable library feature `x`");
        let diagnosis = Diagnosis::of(&result(failed.clone(), Some("1.95"), "1.92")).unwrap();
        assert_eq!(diagnosis.cause, Cause::UnstableFeature);
        assert_eq!(
            diagnosis.declared_newer,
            Some(RustVersion::new(1, 95, None))
        );

        // 1.100 is newer than 1.95 as a number, not as text.
        let diagnosis = Diagnosis::of(&result(failed, Some("1.95"), "1.100")).unwrap();
        assert_eq!(diagnosis.declared_newer, None);
    }

    #[test]
    fn a_patch_release_of_the_same_minor_is_not_newer() {
        let failed = compile_error("error: something");
        let diagnosis = Diagnosis::of(&result(failed, Some("1.85.1"), "1.85")).unwrap();
        assert_eq!(diagnosis.declared_newer, None);
    }

    #[test]
    fn missing_or_malformed_versions_never_claim_a_failure_was_expected() {
        let failed = compile_error("error: something");
        for (declared, toolchain) in [
            (None, "1.88"),
            (Some("1.x"), "1.88"),
            (Some("1.95"), "stable"),
        ] {
            let diagnosis = Diagnosis::of(&result(failed.clone(), declared, toolchain)).unwrap();
            assert_eq!(
                diagnosis.declared_newer, None,
                "{declared:?} on {toolchain}"
            );
        }
    }

    #[test]
    fn passes_have_no_diagnosis() {
        assert_eq!(
            Diagnosis::of(&result(Outcome::Pass, Some("1.95"), "1.88")),
            None
        );
    }
}
