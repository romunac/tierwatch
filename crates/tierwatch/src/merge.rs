//! `tierwatch merge`: combines the job files of one weekly run into one
//! dated results file.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use tierwatch_core::catalog::TargetSelection;
use tierwatch_core::matrix::{JobFile, MatrixSpec, VersionsFile, merge};
use tierwatch_core::timestamp::{is_iso_date, utc_date};

use crate::files::{Layout, read_json, read_toml, write_json};
use crate::probe::unix_now;
use crate::targets::load_toolchains;
use crate::versions::load_crate_list;

/// Options for `tierwatch merge`.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct MergeArgs {
    /// Directory that holds toolchains.toml, targets.toml and crates.toml
    #[arg(long, value_name = "DIR", default_value = "config")]
    pub config: PathBuf,

    /// Pinned crate versions, as written by `tierwatch versions`
    #[arg(long, value_name = "FILE", default_value = "versions.json")]
    pub versions: PathBuf,

    /// Directory to read job files from; every .json file in it is one
    #[arg(long, value_name = "DIR", default_value = "jobs")]
    pub jobs: PathBuf,

    /// Date of the run, YYYY-MM-DD [default: today in UTC]
    #[arg(long, value_parser = parse_date)]
    pub date: Option<String>,

    /// Directory to write <DATE>.json to
    #[arg(long, value_name = "DIR", default_value = "results")]
    pub out_dir: PathBuf,
}

fn parse_date(text: &str) -> Result<String, String> {
    if is_iso_date(text) {
        Ok(text.to_owned())
    } else {
        Err(format!("{text} is not a date in the form YYYY-MM-DD"))
    }
}

/// Merges the job files and writes `<out-dir>/<date>.json`. Returns a
/// one-line summary.
///
/// Checks with no result are listed in the file, not refused, so one failed
/// job does not hold back a week of data.
///
/// # Errors
///
/// Fails if a config or input file is missing or invalid, if the versions
/// file does not match `crates.toml`, if a job file holds results outside
/// the plan, or if the output cannot be written.
pub fn run(args: &MergeArgs) -> anyhow::Result<String> {
    let spec = load_spec(&args.config, &args.versions)?;
    let versions_picked_at = read_json::<VersionsFile>(&args.versions)?.picked_at;
    let jobs = read_jobs(&args.jobs)?;
    let date = match &args.date {
        Some(date) => date.clone(),
        None => utc_date(unix_now()?),
    };

    let results = merge(&spec, &date, &versions_picked_at, jobs)?;
    let out = args.out_dir.join(format!("{date}.json"));
    // One line: thousands of results make a pretty-printed file several
    // times larger and nobody reads it by hand.
    write_json(&out, &results, Layout::Compact)?;

    let passed = results.summary.get("pass").copied().unwrap_or(0);
    let missing = results.missing.len();
    Ok(format!(
        "{passed} of {} checks pass, {missing} missing; results in {}",
        results.expected_checks,
        out.display()
    ))
}

/// The plan of the run: the config's toolchains and build targets, and the
/// pinned versions of the config's crates.
fn load_spec(config: &Path, versions: &Path) -> anyhow::Result<MatrixSpec> {
    let toolchains = load_toolchains(&config.join("toolchains.toml"))?;
    let selection: TargetSelection = read_toml(&config.join("targets.toml"))?;
    let listed = load_crate_list(&config.join("crates.toml"))?;
    let pinned: VersionsFile = read_json(versions)?;

    let listed_names = listed.iter().map(|e| e.name.as_str()).collect::<Vec<_>>();
    let pinned_names = pinned
        .crates
        .iter()
        .map(|c| c.name.as_str())
        .collect::<Vec<_>>();
    if listed_names != pinned_names {
        bail!(
            "{} does not pin the crates that crates.toml lists, in the same order; \
             run `tierwatch versions` again",
            versions.display()
        );
    }

    Ok(MatrixSpec {
        toolchains: toolchains.stable.iter().map(ToString::to_string).collect(),
        targets: selection.build,
        crates: pinned.crates,
    })
}

/// Every `.json` file in the directory, in name order so the merge does not
/// depend on how the file system lists them.
fn read_jobs(dir: &Path) -> anyhow::Result<Vec<JobFile>> {
    let mut paths = fs::read_dir(dir)
        .with_context(|| format!("could not read {}", dir.display()))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .with_context(|| format!("could not read {}", dir.display()))?;
    paths.retain(|path| path.extension().is_some_and(|ext| ext == "json"));
    paths.sort();

    let mut jobs = Vec::with_capacity(paths.len());
    for path in paths {
        let job: JobFile = read_json(&path)?;
        if job.finished_at.is_none() {
            eprintln!(
                "tierwatch: warning: {} is from a job that did not finish; \
                 its missing checks are listed as missing",
                path.display()
            );
        }
        jobs.push(job);
    }
    Ok(jobs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_must_be_real_days() {
        assert_eq!(parse_date("2026-12-11").unwrap(), "2026-12-11");
        for bad in ["2026-02-30", "11/12/2026", "2026-12-11T00:00:00Z", ""] {
            assert!(parse_date(bad).is_err(), "{bad}");
        }
    }
}
