//! `tierwatch versions`: pins the crate versions for one weekly run.
//!
//! Every job of a run reads the pinned versions instead of the live index,
//! so a release published while the run is under way cannot split the
//! results between two versions of a crate.

use std::path::{Path, PathBuf};

use anyhow::Context;
use tierwatch_core::crate_list::{CrateEntry, CrateListConfig};
use tierwatch_core::index::{CrateName, newest_release, parse_index_file};
use tierwatch_core::matrix::{PinnedCrate, VersionsFile};
use tierwatch_core::timestamp::rfc3339_utc;

use crate::files::{Layout, read_file, read_toml, write_json};
use crate::probe::{WorkDir, fetch_index, unix_now};

/// Options for `tierwatch versions`.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct VersionsArgs {
    /// Directory that holds crates.toml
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
/// file. Returns a one-line summary for the terminal.
///
/// # Errors
///
/// Fails if `crates.toml` is missing or invalid, if an index file cannot be
/// read, if a crate has no usable release, or if the output cannot be
/// written. One crate failing fails the run, because a run that silently
/// skipped a crate would publish an incomplete list as if it were whole.
pub fn run(args: &VersionsArgs) -> anyhow::Result<String> {
    let entries = load_crate_list(&args.config.join("crates.toml"))?;
    let work_dir = WorkDir::create()?;
    let picked_at = rfc3339_utc(unix_now()?);

    let crates = entries
        .into_iter()
        .map(|entry| {
            let index_text = match &args.index_dir {
                Some(dir) => read_file(&dir.join(entry.name.as_str()))?,
                None => fetch_index(&entry.name, work_dir.path())?,
            };
            pin(&entry.name, &index_text, entry.group)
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

/// The newest release of one crate, read from its sparse index file.
fn pin(name: &CrateName, index_text: &str, group: String) -> anyhow::Result<PinnedCrate> {
    let releases = parse_index_file(index_text)
        .with_context(|| format!("reading the index file of {name}"))?;
    let release = newest_release(&releases)
        .with_context(|| format!("{name} has no release that is not yanked or a pre-release"))?;
    Ok(PinnedCrate {
        name: name.to_string(),
        version: release.version.to_string(),
        declared_rust_version: release.rust_version.clone(),
        group,
    })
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
        let pinned = pin(&name, index, "Collections".into()).unwrap();
        assert_eq!(
            pinned,
            PinnedCrate {
                name: "heapless".into(),
                version: "0.9.4".into(),
                declared_rust_version: Some("1.88".into()),
                group: "Collections".into(),
            }
        );
    }

    #[test]
    fn a_crate_with_only_yanked_releases_is_an_error() {
        let name: CrateName = "gone".parse().unwrap();
        let error = pin(&name, r#"{"vers":"0.1.0","yanked":true}"#, "G".into()).unwrap_err();
        assert!(error.to_string().contains("gone has no release"), "{error}");
    }
}
