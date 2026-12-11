//! `tierwatch site`: renders the static site from one results file and the
//! target catalog.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use tierwatch_core::catalog::TargetCatalog;
use tierwatch_core::matrix::ResultsFile;
use tierwatch_core::site::{CATALOG_FILE, DATA_DIR, render, results_file_name};
use tierwatch_core::timestamp::is_iso_date;

use crate::files::read_json;

/// Options for `tierwatch site`.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct SiteArgs {
    /// A results file, or a directory of them; from a directory the newest
    /// <YYYY-MM-DD>.json is used
    #[arg(long, value_name = "PATH", default_value = "results")]
    pub results: PathBuf,

    /// The target catalog, as written by `tierwatch targets`
    #[arg(long, value_name = "FILE", default_value = "targets.json")]
    pub targets: PathBuf,

    /// Directory to write the site to; it must not exist yet or be empty
    #[arg(long, value_name = "DIR", default_value = "site")]
    pub out: PathBuf,
}

/// Renders the site into `args.out` and copies the raw JSON next to it.
/// Returns a one-line summary.
///
/// # Errors
///
/// Fails if an input is missing or invalid, if the output directory already
/// holds files, or if a file cannot be written.
pub fn run(args: &SiteArgs) -> anyhow::Result<String> {
    let results_path = newest_results_file(&args.results)?;
    let results: ResultsFile = read_json(&results_path)?;
    // The date names files on the site, so it must be a plain date.
    if !is_iso_date(&results.date) {
        bail!(
            "{} has the date {:?}, which is not YYYY-MM-DD",
            results_path.display(),
            results.date
        );
    }
    let catalog: TargetCatalog = read_json(&args.targets)?;
    let pages = render(&results, &catalog)
        .with_context(|| format!("rendering {}", results_path.display()))?;

    prepare_out_dir(&args.out)?;
    for page in &pages {
        write_file(&args.out.join(&page.path), page.contents.as_bytes())?;
    }
    // Copied byte for byte, so the published data is exactly what the run
    // produced.
    let data = args.out.join(DATA_DIR);
    copy_file(&results_path, &data.join(results_file_name(&results)))?;
    copy_file(&args.targets, &data.join(CATALOG_FILE))?;

    Ok(format!(
        "wrote {} pages for the run of {} to {}",
        pages.len(),
        results.date,
        args.out.display()
    ))
}

/// The file itself, or the newest `<YYYY-MM-DD>.json` in a directory.
fn newest_results_file(path: &Path) -> anyhow::Result<PathBuf> {
    if !path.is_dir() {
        return Ok(path.to_owned());
    }
    let mut newest: Option<(String, PathBuf)> = None;
    for entry in fs::read_dir(path).with_context(|| format!("could not read {}", path.display()))? {
        let entry = entry.with_context(|| format!("could not read {}", path.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(date) = name.strip_suffix(".json") else {
            continue;
        };
        // ISO dates sort the same as text, so the largest name is the newest.
        if is_iso_date(date) && newest.as_ref().is_none_or(|(best, _)| date > best.as_str()) {
            newest = Some((date.to_owned(), entry.path()));
        }
    }
    match newest {
        Some((_, file)) => Ok(file),
        None => bail!("{} holds no <YYYY-MM-DD>.json results file", path.display()),
    }
}

/// Creates the output directory, refusing one that already holds files so
/// pages of a target that was dropped never linger, and nothing of the
/// user's is overwritten.
fn prepare_out_dir(out: &Path) -> anyhow::Result<()> {
    if out.exists() {
        let mut entries =
            fs::read_dir(out).with_context(|| format!("could not read {}", out.display()))?;
        if entries.next().is_some() {
            bail!(
                "{} is not empty; remove it or pick another --out",
                out.display()
            );
        }
    }
    fs::create_dir_all(out).with_context(|| format!("could not create {}", out.display()))
}

fn write_file(path: &Path, contents: &[u8]) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create {}", parent.display()))?;
    }
    fs::write(path, contents).with_context(|| format!("could not write {}", path.display()))
}

fn copy_file(from: &Path, to: &Path) -> anyhow::Result<()> {
    let contents = fs::read(from).with_context(|| format!("could not read {}", from.display()))?;
    write_file(to, &contents)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::WorkDir;

    #[test]
    fn a_directory_gives_its_newest_results_file() {
        let dir = WorkDir::create().unwrap();
        for name in [
            "2026-12-07.json",
            "2026-12-14.json",
            "notes.json",
            "2026-12-21.txt",
        ] {
            fs::write(dir.path().join(name), "{}").unwrap();
        }
        let newest = newest_results_file(dir.path()).unwrap();
        assert_eq!(newest, dir.path().join("2026-12-14.json"));

        let file = dir.path().join("2026-12-07.json");
        assert_eq!(newest_results_file(&file).unwrap(), file);
    }

    #[test]
    fn a_directory_without_results_is_an_error() {
        let dir = WorkDir::create().unwrap();
        fs::write(dir.path().join("latest.json"), "{}").unwrap();
        let error = newest_results_file(dir.path()).unwrap_err();
        assert!(
            error.to_string().contains("no <YYYY-MM-DD>.json"),
            "{error}"
        );
    }

    #[test]
    fn a_full_output_directory_is_refused() {
        let dir = WorkDir::create().unwrap();
        let out = dir.path().join("site");
        prepare_out_dir(&out).unwrap();
        prepare_out_dir(&out).unwrap();
        fs::write(out.join("index.html"), "old").unwrap();
        let error = prepare_out_dir(&out).unwrap_err();
        assert!(error.to_string().contains("is not empty"), "{error}");
        assert_eq!(fs::read_to_string(out.join("index.html")).unwrap(), "old");
    }
}
