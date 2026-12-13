//! Reading crates.io's sparse index.
//!
//! Each crate has one index file with one JSON object per published version.
//! tierwatch reads it to pick the version to check and its declared
//! `rust-version`. Fetching the file is the binary's job; this module only
//! names it and parses it.
//!
//! Format: <https://doc.rust-lang.org/cargo/reference/registry-index.html>

use std::fmt;
use std::str::FromStr;

use semver::Version;
use serde::Deserialize;

use crate::diagnose::newer_than;
use crate::toolchain::RustVersion;

/// Base URL of crates.io's sparse index.
pub const SPARSE_INDEX_URL: &str = "https://index.crates.io";

/// Longest crate name crates.io accepts.
const MAX_CRATE_NAME_LEN: usize = 64;

/// A crate name that crates.io could accept.
///
/// The name ends up in a URL and in a generated `Cargo.toml`, so it is
/// checked once here and every later step can trust it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CrateName(String);

impl CrateName {
    /// The name as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The file's path in the sparse index, relative to its root.
    ///
    /// The index groups files by the first letters of the lower-cased
    /// name: `1/a`, `2/ab`, `3/a/abc`, and `he/ap/heapless` for longer names.
    #[must_use]
    pub fn index_path(&self) -> String {
        let name = self.0.to_ascii_lowercase();
        match name.len() {
            1 => format!("1/{name}"),
            2 => format!("2/{name}"),
            3 => format!("3/{}/{name}", &name[..1]),
            _ => format!("{}/{}/{name}", &name[..2], &name[2..4]),
        }
    }

    /// The full URL of the crate's index file on crates.io.
    #[must_use]
    pub fn index_url(&self) -> String {
        format!("{SPARSE_INDEX_URL}/{}", self.index_path())
    }
}

impl fmt::Display for CrateName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a string is not a crate name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseCrateNameError {
    input: String,
}

impl fmt::Display for ParseCrateNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{}` is not a crate name; expected up to {MAX_CRATE_NAME_LEN} ASCII letters, digits, `-` or `_`, starting with a letter",
            self.input
        )
    }
}

impl std::error::Error for ParseCrateNameError {}

impl FromStr for CrateName {
    type Err = ParseCrateNameError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let valid = input.len() <= MAX_CRATE_NAME_LEN
            && input.starts_with(|c: char| c.is_ascii_alphabetic())
            && input
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if valid {
            Ok(CrateName(input.to_owned()))
        } else {
            Err(ParseCrateNameError {
                input: input.to_owned(),
            })
        }
    }
}

/// One published version of a crate, as the index lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The version number.
    pub version: Version,
    /// Whether the version was yanked. Cargo never picks a yanked version
    /// for a new lockfile.
    pub yanked: bool,
    /// The `rust-version` the crate declares, if any, such as `1.88`.
    pub rust_version: Option<String>,
}

/// Why an index file could not be read.
#[derive(Debug)]
pub struct IndexError {
    line: usize,
    reason: String,
}

impl fmt::Display for IndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "index line {}: {}", self.line, self.reason)
    }
}

impl std::error::Error for IndexError {}

// Only the fields tierwatch needs; serde skips `deps`, `features` and the
// rest, so new index fields cannot break parsing.
#[derive(Deserialize)]
struct RawLine {
    vers: String,
    #[serde(default)]
    yanked: bool,
    #[serde(default)]
    rust_version: Option<String>,
}

/// Parses an index file: one JSON object per line.
///
/// # Errors
///
/// Fails on the first line that is not a JSON object with a valid `vers`,
/// and when the file lists no versions at all.
pub fn parse_index_file(text: &str) -> Result<Vec<Release>, IndexError> {
    let mut releases = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let error = |reason: String| IndexError {
            line: index + 1,
            reason,
        };
        let raw: RawLine = serde_json::from_str(line).map_err(|e| error(e.to_string()))?;
        let version = Version::parse(&raw.vers)
            .map_err(|e| error(format!("`{}` is not a version: {e}", raw.vers)))?;
        releases.push(Release {
            version,
            yanked: raw.yanked,
            rust_version: raw.rust_version,
        });
    }
    if releases.is_empty() {
        return Err(IndexError {
            line: 0,
            reason: "the file lists no versions".to_owned(),
        });
    }
    Ok(releases)
}

/// The newest version that is neither yanked nor a pre-release.
///
/// This is the version a new user gets from `cargo add`.
#[must_use]
pub fn newest_release(releases: &[Release]) -> Option<&Release> {
    releases
        .iter()
        .filter(|release| !release.yanked && release.version.pre.is_empty())
        .max_by(|a, b| a.version.cmp(&b.version))
}

/// The newest release that declares support for `toolchain`: not yanked,
/// not a pre-release, and with a declared `rust-version` no newer than the
/// toolchain.
///
/// A release that declares no `rust-version` counts as supporting every
/// toolchain, as it does for Cargo's Rust-version-aware resolver. A release
/// whose `rust-version` does not parse is skipped, so a malformed value is
/// never offered as a fit. Only major and minor count, as in
/// [`Diagnosis`](crate::diagnose::Diagnosis): `1.85.1` fits toolchain `1.85`.
#[must_use]
pub fn newest_release_for(releases: &[Release], toolchain: RustVersion) -> Option<&Release> {
    releases
        .iter()
        .filter(|release| !release.yanked && release.version.pre.is_empty())
        .filter(|release| match release.rust_version.as_deref() {
            None => true,
            Some(declared) => declared
                .parse::<RustVersion>()
                .is_ok_and(|declared| !newer_than(declared, toolchain)),
        })
        .max_by(|a, b| a.version.cmp(&b.version))
}

/// The release with exactly this version, if the index lists it.
#[must_use]
pub fn find_release<'a>(releases: &'a [Release], version: &Version) -> Option<&'a Release> {
    releases.iter().find(|release| &release.version == version)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> CrateName {
        text.parse().unwrap()
    }

    // Trimmed lines from the real heapless index file, fetched 2026-12-11.
    const HEAPLESS_INDEX: &str = concat!(
        r#"{"name":"heapless","vers":"0.7.17","deps":[],"cksum":"x","features":{},"yanked":false}"#,
        "\n",
        r#"{"name":"heapless","vers":"0.8.0","deps":[],"cksum":"x","features":{},"yanked":false,"v":2}"#,
        "\n",
        r#"{"name":"heapless","vers":"0.9.0","deps":[],"cksum":"x","features":{},"yanked":true,"v":2}"#,
        "\n",
        r#"{"name":"heapless","vers":"0.9.4","deps":[],"cksum":"x","features":{},"yanked":false,"rust_version":"1.88","v":2}"#,
        "\n",
        r#"{"name":"heapless","vers":"1.0.0-alpha.1","deps":[],"cksum":"x","features":{},"yanked":false,"v":2}"#,
        "\n",
    );

    #[test]
    fn index_paths_follow_the_registry_layout() {
        assert_eq!(name("a").index_path(), "1/a");
        assert_eq!(name("ab").index_path(), "2/ab");
        assert_eq!(name("abc").index_path(), "3/a/abc");
        assert_eq!(name("heapless").index_path(), "he/ap/heapless");
        assert_eq!(name("Serde_JSON").index_path(), "se/rd/serde_json");
        assert_eq!(
            name("heapless").index_url(),
            "https://index.crates.io/he/ap/heapless"
        );
    }

    #[test]
    fn crate_names_are_checked() {
        for good in ["heapless", "embedded-hal", "critical_section", "a", "x86"] {
            assert!(good.parse::<CrateName>().is_ok(), "{good}");
        }
        let too_long = "a".repeat(MAX_CRATE_NAME_LEN + 1);
        for bad in [
            "",
            "1password",
            "-dash",
            "has space",
            "dots.not.allowed",
            "../etc",
            "quote\"",
            too_long.as_str(),
        ] {
            assert!(bad.parse::<CrateName>().is_err(), "accepted `{bad}`");
        }
    }

    #[test]
    fn index_file_parses_with_defaults() {
        let releases = parse_index_file(HEAPLESS_INDEX).unwrap();
        assert_eq!(releases.len(), 5);
        assert_eq!(releases[0].version, Version::new(0, 7, 17));
        assert!(!releases[0].yanked);
        assert_eq!(releases[0].rust_version, None);
        assert!(releases[2].yanked);
        assert_eq!(releases[3].rust_version.as_deref(), Some("1.88"));
    }

    #[test]
    fn newest_release_skips_yanked_and_prereleases() {
        let releases = parse_index_file(HEAPLESS_INDEX).unwrap();
        let newest = newest_release(&releases).unwrap();
        assert_eq!(newest.version, Version::new(0, 9, 4));

        let only_bad = parse_index_file(concat!(
            r#"{"vers":"0.9.0","yanked":true}"#,
            "\n",
            r#"{"vers":"1.0.0-rc.1"}"#
        ))
        .unwrap();
        assert_eq!(newest_release(&only_bad), None);
    }

    #[test]
    fn newest_release_for_a_toolchain_respects_the_declared_rust_version() {
        // Trimmed from the real lock_api index file, fetched 2026-12-13.
        let releases = parse_index_file(concat!(
            r#"{"vers":"0.4.10"}"#,
            "\n",
            r#"{"vers":"0.4.13","rust_version":"1.64.0"}"#,
            "\n",
            r#"{"vers":"0.4.14","rust_version":"1.71.0"}"#,
            "\n",
            r#"{"vers":"0.4.15","rust_version":"1.71.0","yanked":true}"#,
            "\n",
            r#"{"vers":"0.5.0-rc.1","rust_version":"1.80"}"#,
            "\n",
            r#"{"vers":"0.5.0","rust_version":"1.95"}"#,
        ))
        .unwrap();
        let fit = |toolchain: &str| {
            newest_release_for(&releases, toolchain.parse().unwrap())
                .map(|release| release.version.to_string())
        };
        assert_eq!(fit("1.100").as_deref(), Some("0.5.0"));
        assert_eq!(fit("1.95").as_deref(), Some("0.5.0"));
        assert_eq!(fit("1.88").as_deref(), Some("0.4.14"));
        assert_eq!(fit("1.71").as_deref(), Some("0.4.14"));
        assert_eq!(fit("1.70").as_deref(), Some("0.4.13"));
        // Releases with no rust-version fit every toolchain.
        assert_eq!(fit("1.50").as_deref(), Some("0.4.10"));
    }

    #[test]
    fn malformed_rust_versions_never_fit() {
        let releases = parse_index_file(concat!(
            r#"{"vers":"1.0.0","rust_version":"1.60"}"#,
            "\n",
            r#"{"vers":"1.1.0","rust_version":"soon"}"#,
        ))
        .unwrap();
        let fit = newest_release_for(&releases, "1.88".parse().unwrap()).unwrap();
        assert_eq!(fit.version, Version::new(1, 0, 0));
        assert!(newest_release_for(&releases, "1.59".parse().unwrap()).is_none());
    }

    #[test]
    fn find_release_matches_exactly() {
        let releases = parse_index_file(HEAPLESS_INDEX).unwrap();
        let found = find_release(&releases, &Version::new(0, 8, 0)).unwrap();
        assert_eq!(found.version.to_string(), "0.8.0");
        assert!(find_release(&releases, &Version::new(0, 8, 1)).is_none());
    }

    #[test]
    fn bad_index_files_name_the_line() {
        let error = parse_index_file("{\"vers\":\"0.1.0\"}\nnot json\n").unwrap_err();
        assert!(error.to_string().starts_with("index line 2:"), "{error}");

        let error = parse_index_file("{\"vers\":\"one\"}").unwrap_err();
        assert!(
            error.to_string().contains("`one` is not a version"),
            "{error}"
        );

        let error = parse_index_file("\n\n").unwrap_err();
        assert!(error.to_string().contains("no versions"), "{error}");
    }
}
