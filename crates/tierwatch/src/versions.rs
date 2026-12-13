//! `tierwatch versions`: pins the crate versions for one weekly run.
//!
//! Every job of a run reads the pinned versions instead of the live index,
//! so a release published while the run is under way cannot split the
//! results between two versions of a crate.

use std::path::{Path, PathBuf};

use anyhow::Context;
use tierwatch_core::crate_list::{CrateEntry, CrateListConfig};
use tierwatch_core::index::{
    CrateName, Release, newest_release, newest_release_for, parse_index_file,
};
use tierwatch_core::matrix::{PinnedCrate, ReleaseForToolchain, VersionsFile};
use tierwatch_core::timestamp::rfc3339_utc;
use tierwatch_core::toolchain::RustVersion;

use crate::files::{Layout, read_file, read_toml, write_json};
use crate::probe::{WorkDir, fetch_index, unix_now};
use crate::targets::load_toolchains;

/// Options for `tierwatch versions`.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct VersionsArgs {
    /// Directory that holds crates.toml and toolchains.toml
    #[arg(long, value_name = "DIR", default_value = "config")]
    pub config: PathBuf,

    /// File to write the pinned versions to
    #[arg(long, value_name = "FILE", default_value = "versions.json")]
    pub out: PathBuf,

    /// Read each crate's sparse index file from DIR/<crate> instead of
    /// crates.io
    #[arg(long, value_name = "DIR")]
    pub index_dir: Option<PathBuf>,
}

/// Reads and checks `crates.toml`.
pub(crate) fn load_crate_list(path: &Path) -> anyhow::Result<Vec<CrateEntry>> {
    let config: CrateListConfig = read_toml(path)?;
    config
        .validate()
        .with_context(|| format!("{} is not valid", path.display()))
}

/// Pins the newest release of every listed crate and writes the versions
/// file. For every checked toolchain older than a pinned release's declared
/// `rust-version`, it also records the newest release that declares support
/// for that toolchain. Returns a one-line summary for the terminal.
///
/// # Errors
///
/// Fails if `crates.toml` or `toolchains.toml` is missing or invalid, if an
/// index file cannot be
/// read, if a crate has no usable release, or if the output cannot be
/// written. One crate failing fails the run, because a run that silently
/// skipped a crate would publish an incomplete list as if it were whole.
pub fn run(args: &VersionsArgs) -> anyhow::Result<String> {
    let entries = load_crate_list(&args.config.join("crates.toml"))?;
    let toolchains = load_toolchains(&args.config.join("toolchains.toml"))?.stable;
    let work_dir = WorkDir::create()?;
    let picked_at = rfc3339_utc(unix_now()?);

    let crates = entries
        .into_iter()
        .map(|entry| {
            let index_text = match &args.index_dir {
                Some(dir) => read_file(&dir.join(entry.name.as_str()))?,
                None => fetch_index(&entry.name, work_dir.path())?,
            };
            pin(&entry.name, &index_text, entry.group, &toolchains)
        })
        .collect::<anyhow::Result<Vec<_>>>()?;

    let count = crates.len();
    write_json(
        &args.out,
        &VersionsFile { picked_at, crates },
        Layout::Pretty,
    )?;
    // The fetched index files are no longer needed.
    drop(work_dir);
    Ok(format!(
        "pinned {count} crate versions in {}",
        args.out.display()
    ))
}

/// The newest release of one crate, read from its sparse index file, with
/// the newest release for each of `toolchains` (newest first) that the
/// pinned release does not declare support for.
fn pin(
    name: &CrateName,
    index_text: &str,
    group: String,
    toolchains: &[RustVersion],
) -> anyhow::Result<PinnedCrate> {
    let releases = parse_index_file(index_text)
        .with_context(|| format!("reading the index file of {name}"))?;
    let release = newest_release(&releases)
        .with_context(|| format!("{name} has no release that is not yanked or a pre-release"))?;
    Ok(PinnedCrate {
        name: name.to_string(),
        version: release.version.to_string(),
        declared_rust_version: release.rust_version.clone(),
        group,
        releases_for_older_toolchains: releases_for_older_toolchains(
            &releases, release, toolchains,
        ),
    })
}

/// For each toolchain the pinned release does not support, by its own
/// declaration, the newest release that does. A pinned release with no
/// `rust-version`, or one that does not parse, gets none: there is nothing
/// to fall back from.
fn releases_for_older_toolchains(
    releases: &[Release],
    pinned: &Release,
    toolchains: &[RustVersion],
) -> Vec<ReleaseForToolchain> {
    let Some(declared) = pinned
        .rust_version
        .as_deref()
        .and_then(|v| v.parse::<RustVersion>().ok())
    else {
        return Vec::new();
    };
    toolchains
        .iter()
        .filter(|toolchain| declared.release() > toolchain.release())
        .map(|&toolchain| {
            let fit = newest_release_for(releases, toolchain);
            ReleaseForToolchain {
                toolchain: toolchain.to_string(),
                version: fit.map(|r| r.version.to_string()),
                declared_rust_version: fit.and_then(|r| r.rust_version.clone()),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_usable_release_is_pinned() {
        let name: CrateName = "heapless".parse().unwrap();
        let index = concat!(
            r#"{"vers":"0.8.0","rust_version":"1.63"}"#,
            "\n",
            r#"{"vers":"0.9.4","rust_version":"1.88"}"#,
            "\n",
            r#"{"vers":"0.9.5","yanked":true}"#,
            "\n",
            r#"{"vers":"1.0.0-rc.1"}"#,
        );
        let pinned = pin(&name, index, "Collections".into(), &[]).unwrap();
        assert_eq!(
            pinned,
            PinnedCrate {
                name: "heapless".into(),
                version: "0.9.4".into(),
                declared_rust_version: Some("1.88".into()),
                group: "Collections".into(),
                releases_for_older_toolchains: Vec::new(),
            }
        );
    }

    fn toolchains(list: &[&str]) -> Vec<RustVersion> {
        list.iter().map(|t| t.parse().unwrap()).collect()
    }

    #[test]
    fn older_toolchains_get_the_newest_release_that_declares_them() {
        let name: CrateName = "fixed".parse().unwrap();
        // Trimmed from the real fixed index file, fetched 2026-12-13.
        let index = concat!(
            r#"{"vers":"1.28.0","rust_version":"1.79"}"#,
            "\n",
            r#"{"vers":"1.30.0","rust_version":"1.85"}"#,
            "\n",
            r#"{"vers":"1.31.0","rust_version":"1.93"}"#,
        );
        let pinned = pin(
            &name,
            index,
            "Numbers".into(),
            &toolchains(&["1.100", "1.96", "1.92", "1.88", "1.78"]),
        )
        .unwrap();
        assert_eq!(pinned.version, "1.31.0");
        let fit =
            |toolchain: &str, version: Option<&str>, declared: Option<&str>| ReleaseForToolchain {
                toolchain: toolchain.into(),
                version: version.map(Into::into),
                declared_rust_version: declared.map(Into::into),
            };
        assert_eq!(
            pinned.releases_for_older_toolchains,
            [
                fit("1.92", Some("1.30.0"), Some("1.85")),
                fit("1.88", Some("1.30.0"), Some("1.85")),
                fit("1.78", None, None),
            ]
        );
    }

    #[test]
    fn a_pinned_release_without_rust_version_needs_no_older_release() {
        let name: CrateName = "libm".parse().unwrap();
        let index = concat!(
            r#"{"vers":"0.2.1","rust_version":"1.63"}"#,
            "\n",
            r#"{"vers":"0.2.2"}"#,
        );
        let pinned = pin(&name, index, "Numbers".into(), &toolchains(&["1.88"])).unwrap();
        assert_eq!(pinned.releases_for_older_toolchains, Vec::new());
    }

    #[test]
    fn a_crate_with_only_yanked_releases_is_an_error() {
        let name: CrateName = "gone".parse().unwrap();
        let error = pin(&name, r#"{"vers":"0.1.0","yanked":true}"#, "G".into(), &[]).unwrap_err();
        assert!(error.to_string().contains("gone has no release"), "{error}");
    }
}
