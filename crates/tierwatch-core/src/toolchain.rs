//! Rust versions and the toolchain list from `config/toolchains.toml`.

use std::cmp::Reverse;
use std::fmt;
use std::str::FromStr;

use serde::Deserialize;

/// A stable Rust release, such as `1.88` or `1.85.1`.
///
/// Versions are compared as numbers, so `1.100` sorts after `1.88`. A plain
/// string sort would get that wrong once Rust passes 1.99.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RustVersion {
    major: u32,
    minor: u32,
    // `None` means "latest patch release", which is how rustup reads `1.88`.
    patch: Option<u32>,
}

impl RustVersion {
    /// The oldest toolchain tierwatch checks.
    ///
    /// Cargo 1.78 is the first that reads version 4 lockfiles, which newer
    /// Cargo writes by default, so older toolchains cannot use the lockfiles
    /// that tierwatch generates.
    pub const OLDEST_SUPPORTED: RustVersion = RustVersion {
        major: 1,
        minor: 78,
        patch: None,
    };

    /// Builds a version from its parts.
    #[must_use]
    pub const fn new(major: u32, minor: u32, patch: Option<u32>) -> Self {
        RustVersion {
            major,
            minor,
            patch,
        }
    }

    /// The release as major and minor numbers, without the patch level.
    #[must_use]
    pub const fn release(self) -> (u32, u32) {
        (self.major, self.minor)
    }
}

impl fmt::Display for RustVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)?;
        if let Some(patch) = self.patch {
            write!(f, ".{patch}")?;
        }
        Ok(())
    }
}

/// Why a string is not a Rust version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseVersionError {
    input: String,
}

impl fmt::Display for ParseVersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{}` is not a Rust version; expected two or three numbers such as `1.88` or `1.85.1`",
            self.input
        )
    }
}

impl std::error::Error for ParseVersionError {}

impl FromStr for RustVersion {
    type Err = ParseVersionError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let error = || ParseVersionError {
            input: input.to_owned(),
        };
        // `u32::from_str` accepts a leading `+`, which no Rust version has.
        let number = |part: &str| -> Result<u32, ParseVersionError> {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(error());
            }
            part.parse().map_err(|_| error())
        };

        let mut parts = input.split('.');
        let major = number(parts.next().ok_or_else(error)?)?;
        let minor = number(parts.next().ok_or_else(error)?)?;
        let patch = parts.next().map(number).transpose()?;
        if parts.next().is_some() {
            return Err(error());
        }
        Ok(RustVersion::new(major, minor, patch))
    }
}

/// `config/toolchains.toml` as written, before any checks.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolchainConfig {
    /// The nightly that supplies target metadata, such as `nightly-2026-12-09`.
    pub nightly: String,
    /// Stable toolchains to check, such as `["1.100", "1.96"]`.
    pub stable: Vec<String>,
}

/// A checked toolchain list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toolchains {
    /// The pinned nightly, as a rustup toolchain name.
    pub nightly: String,
    /// Stable toolchains, newest first, with no duplicates.
    pub stable: Vec<RustVersion>,
}

/// Everything wrong with a [`ToolchainConfig`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolchainConfigError {
    problems: Vec<String>,
}

impl ToolchainConfigError {
    /// One sentence per problem found.
    #[must_use]
    pub fn problems(&self) -> &[String] {
        &self.problems
    }
}

impl fmt::Display for ToolchainConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid toolchain config: {}", self.problems.join("; "))
    }
}

impl std::error::Error for ToolchainConfigError {}

impl ToolchainConfig {
    /// Checks the config and sorts the stable toolchains newest first.
    ///
    /// Every problem is reported at once, so one edit can fix them all.
    ///
    /// # Errors
    ///
    /// Returns an error if the nightly name is not `nightly-YYYY-MM-DD`, if
    /// the stable list is empty, or if a stable entry is not a version, is
    /// older than [`RustVersion::OLDEST_SUPPORTED`] or appears twice.
    pub fn validate(&self) -> Result<Toolchains, ToolchainConfigError> {
        let mut problems = Vec::new();

        if !is_dated_nightly(&self.nightly) {
            problems.push(format!(
                "nightly `{}` must be a dated nightly such as `nightly-2026-12-09`, so results can be reproduced",
                self.nightly
            ));
        }
        if self.stable.is_empty() {
            problems.push("the stable list is empty".to_owned());
        }

        let mut stable: Vec<RustVersion> = Vec::with_capacity(self.stable.len());
        for entry in &self.stable {
            match entry.parse::<RustVersion>() {
                Err(error) => problems.push(error.to_string()),
                Ok(version) if version < RustVersion::OLDEST_SUPPORTED => problems.push(format!(
                    "{version} is older than the oldest supported toolchain, {}",
                    RustVersion::OLDEST_SUPPORTED
                )),
                Ok(version) if stable.contains(&version) => {
                    problems.push(format!("{version} is listed twice"));
                }
                Ok(version) => stable.push(version),
            }
        }

        if !problems.is_empty() {
            return Err(ToolchainConfigError { problems });
        }
        stable.sort_unstable_by_key(|&version| Reverse(version));
        Ok(Toolchains {
            nightly: self.nightly.clone(),
            stable,
        })
    }
}

/// True for `nightly-YYYY-MM-DD` with a plausible month and day.
fn is_dated_nightly(name: &str) -> bool {
    let Some(date) = name.strip_prefix("nightly-") else {
        return false;
    };
    let parts: Vec<&str> = date.split('-').collect();
    let [year, month, day] = parts.as_slice() else {
        return false;
    };
    let all_digits = |s: &str, len: usize| s.len() == len && s.bytes().all(|b| b.is_ascii_digit());
    if !(all_digits(year, 4) && all_digits(month, 2) && all_digits(day, 2)) {
        return false;
    }
    let in_range = |s: &str, max: u8| s.parse::<u8>().is_ok_and(|n| (1..=max).contains(&n));
    in_range(month, 12) && in_range(day, 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(nightly: &str, stable: &[&str]) -> ToolchainConfig {
        ToolchainConfig {
            nightly: nightly.to_owned(),
            stable: stable.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn versions_parse_and_print_back() {
        for text in ["1.88", "1.100", "1.85.1", "2.0.0"] {
            let version: RustVersion = text.parse().unwrap();
            assert_eq!(version.to_string(), text);
        }
    }

    #[test]
    fn malformed_versions_are_rejected() {
        for text in [
            "", "1", "1.", ".88", "1.88.", "1.8x", "+1.88", "1.88.0.1", " 1.88", "v1.88",
        ] {
            assert!(text.parse::<RustVersion>().is_err(), "accepted `{text}`");
        }
    }

    #[test]
    fn versions_compare_as_numbers() {
        let newer: RustVersion = "1.100".parse().unwrap();
        let older: RustVersion = "1.88".parse().unwrap();
        assert!(newer > older);
        assert!("1.85.1".parse::<RustVersion>().unwrap() > "1.85".parse().unwrap());
    }

    #[test]
    fn valid_config_is_sorted_newest_first() {
        let toolchains = config("nightly-2026-12-09", &["1.88", "1.100", "1.92"])
            .validate()
            .unwrap();
        let names: Vec<String> = toolchains.stable.iter().map(ToString::to_string).collect();
        assert_eq!(names, ["1.100", "1.92", "1.88"]);
        assert_eq!(toolchains.nightly, "nightly-2026-12-09");
    }

    #[test]
    fn oldest_supported_toolchain_is_accepted() {
        assert!(config("nightly-2026-12-09", &["1.78"]).validate().is_ok());
    }

    #[test]
    fn every_problem_is_reported_at_once() {
        let error = config("nightly", &["1.77", "1.90", "1.90", "latest"])
            .validate()
            .unwrap_err();
        let problems = error.problems();
        assert_eq!(problems.len(), 4, "{problems:?}");
        assert!(problems[0].contains("dated nightly"));
        assert!(problems[1].contains("1.77 is older"));
        assert!(problems[2].contains("1.90 is listed twice"));
        assert!(problems[3].contains("`latest` is not a Rust version"));
    }

    #[test]
    fn empty_stable_list_is_rejected() {
        let error = config("nightly-2026-12-09", &[]).validate().unwrap_err();
        assert_eq!(error.problems(), ["the stable list is empty"]);
    }

    #[test]
    fn nightly_names_must_carry_a_real_date() {
        for good in ["nightly-2026-12-09", "nightly-2025-01-31"] {
            assert!(is_dated_nightly(good), "{good}");
        }
        for bad in [
            "nightly",
            "nightly-2026-13-01",
            "nightly-2026-00-10",
            "nightly-2026-12-32",
            "nightly-26-12-09",
            "nightly-2026-12-9",
            "beta-2026-12-09",
            "nightly-2026-12-09-x86_64-unknown-linux-gnu",
        ] {
            assert!(!is_dated_nightly(bad), "{bad}");
        }
    }
}
