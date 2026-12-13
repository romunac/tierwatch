//! `tierwatch site`: renders the static site from one results file and the
//! target catalog, with the changes since an earlier results file.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use tierwatch_core::catalog::TargetCatalog;
use tierwatch_core::compare::compare;
use tierwatch_core::history::{HISTORY_FILE, RunSummary, markdown_summary, newest_first};
use tierwatch_core::matrix::{RESULTS_FORMAT, ResultsFile};
use tierwatch_core::site::{
    BaseUrl, CATALOG_FILE, DATA_DIR, LATEST_RESULTS_FILE, newer_stable_than_checked,
    render_with_history, results_file_name, sitemap,
};
use tierwatch_core::timestamp::is_iso_date;

use crate::files::{Layout, read_json, write_json};

/// Options for `tierwatch site`.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct SiteArgs {
    /// A results file, or a directory of them; from a directory the newest
    /// <YYYY-MM-DD>.json is used, and the one before it for "Changes since"
    #[arg(long, value_name = "PATH", default_value = "results")]
    pub results: PathBuf,

    /// An earlier results file to list the changes since; overrides the one
    /// picked from a --results directory
    #[arg(long, value_name = "FILE")]
    pub previous: Option<PathBuf>,

    /// The target catalog, as written by `tierwatch targets`
    #[arg(long, value_name = "FILE", default_value = "targets.json")]
    pub targets: PathBuf,

    /// Directory to write the site to; it must not exist yet or be empty
    #[arg(long, value_name = "DIR", default_value = "site")]
    pub out: PathBuf,

    /// The https address the site is served at, ending in /; with it,
    /// sitemap.xml is written too, for submitting to search engines
    #[arg(long, value_name = "URL")]
    pub base_url: Option<BaseUrl>,

    /// Append a short Markdown summary of the run to FILE, such as the step
    /// summary file of a GitHub Actions job
    #[arg(long, value_name = "FILE")]
    pub step_summary: Option<PathBuf>,
}

/// Renders the site into `args.out` and copies the raw JSON next to it.
/// Returns a one-line summary.
///
/// # Errors
///
/// Fails if an input is missing or invalid, if the output directory already
/// holds files, or if a file cannot be written.
pub fn run(args: &SiteArgs) -> anyhow::Result<String> {
    let (results_path, older) = results_files(&args.results)?;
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
    // A file named with --previous must work. One picked from the results
    // directory only adds a section, so a problem with it is a warning: the
    // weekly site still goes out, for example in the first week after a
    // results format change.
    let previous = match (&args.previous, &older) {
        (Some(path), _) => Some(read_previous(path, &results)?),
        (None, Some(path)) => match read_previous(path, &results) {
            Ok(previous) => Some(previous),
            Err(error) => {
                eprintln!("tierwatch: warning: not listing changes: {error:#}");
                None
            }
        },
        (None, None) => None,
    };
    let changes = previous.map(|previous| compare(&previous, &results));
    let history = history(&args.results, &results_path, &results)?;
    let pages = render_with_history(&results, changes.as_ref(), &catalog, &history)
        .with_context(|| format!("rendering {}", results_path.display()))?;

    prepare_out_dir(&args.out)?;
    for page in &pages {
        write_file(&args.out.join(&page.path), page.contents.as_bytes())?;
    }
    // Copied byte for byte, so the published data is exactly what the run
    // produced.
    let data = args.out.join(DATA_DIR);
    copy_file(&results_path, &data.join(results_file_name(&results)))?;
    copy_file(&results_path, &data.join(LATEST_RESULTS_FILE))?;
    copy_file(&args.targets, &data.join(CATALOG_FILE))?;
    write_json(&data.join(HISTORY_FILE), &history, Layout::Pretty)?;
    if let Some(path) = &args.step_summary {
        let current = history.iter().find(|run| run.date == results.date);
        if let Some(run) = current {
            append_file(path, &markdown_summary(run, changes.as_ref()))?;
        }
    }
    if let Some(base) = &args.base_url {
        let paths: Vec<&str> = pages.iter().map(|p| p.path.as_str()).collect();
        write_file(
            &args.out.join("sitemap.xml"),
            sitemap(base, &paths, &results.date).as_bytes(),
        )?;
    }

    if let Some(newer) = newer_stable_than_checked(&results) {
        // In GitHub Actions the `::warning::` prefix puts the line on the
        // run's summary page, where a maintainer sees it.
        let prefix = if std::env::var_os("GITHUB_ACTIONS").is_some_and(|v| v == "true") {
            "::warning::"
        } else {
            "tierwatch: warning: "
        };
        eprintln!(
            "{prefix}Rust {newer} is out but this run checked only older toolchains; \
             move config/toolchains.toml forward"
        );
    }

    let since = changes.as_ref().map_or_else(String::new, |changes| {
        format!(
            "; since {}: {} newly failing, {} newly building",
            changes.previous_date,
            changes.newly_failing.len(),
            changes.newly_building.len()
        )
    });
    Ok(format!(
        "wrote {} pages for the run of {} to {}{since}",
        pages.len(),
        results.date,
        args.out.display()
    ))
}

/// Reads the earlier results file, refusing one the current run cannot be
/// compared with because it uses another format or is not earlier.
fn read_previous(path: &Path, current: &ResultsFile) -> anyhow::Result<ResultsFile> {
    let previous: ResultsFile = read_json(path)?;
    if previous.format != RESULTS_FORMAT {
        bail!(
            "{} has results format {}, but this tierwatch compares format {} only",
            path.display(),
            previous.format,
            RESULTS_FORMAT
        );
    }
    if !is_iso_date(&previous.date) || previous.date >= current.date {
        bail!(
            "{} is from {:?}, which is not earlier than the run of {}",
            path.display(),
            previous.date,
            current.date
        );
    }
    Ok(previous)
}

/// One summary per run: the current one and, when `--results` is a
/// directory, every other `<YYYY-MM-DD>.json` in it, newest first. An older
/// file that cannot be read is left out with a warning, so one bad file
/// never stops the weekly site.
fn history(
    results_arg: &Path,
    current_path: &Path,
    current: &ResultsFile,
) -> anyhow::Result<Vec<RunSummary>> {
    let mut runs = vec![RunSummary::of(current)];
    if results_arg.is_dir() {
        for (_, path) in dated_files(results_arg)? {
            if path == current_path {
                continue;
            }
            match read_json::<ResultsFile>(&path) {
                Ok(older) if older.format == RESULTS_FORMAT => runs.push(RunSummary::of(&older)),
                Ok(older) => eprintln!(
                    "tierwatch: warning: leaving {} out of the history: results format {}",
                    path.display(),
                    older.format
                ),
                Err(error) => eprintln!(
                    "tierwatch: warning: leaving {} out of the history: {error:#}",
                    path.display()
                ),
            }
        }
    }
    Ok(newest_first(runs))
}

/// Every `<YYYY-MM-DD>.json` in a directory with its date, oldest first.
fn dated_files(dir: &Path) -> anyhow::Result<Vec<(String, PathBuf)>> {
    let mut dated: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("could not read {}", dir.display()))? {
        let entry = entry.with_context(|| format!("could not read {}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(date) = name.strip_suffix(".json") {
            if is_iso_date(date) {
                dated.push((date.to_owned(), entry.path()));
            }
        }
    }
    // ISO dates sort the same as text.
    dated.sort();
    Ok(dated)
}

/// The file itself, or the newest `<YYYY-MM-DD>.json` in a directory and,
/// if there is one, the newest before it.
fn results_files(path: &Path) -> anyhow::Result<(PathBuf, Option<PathBuf>)> {
    if !path.is_dir() {
        return Ok((path.to_owned(), None));
    }
    let mut dated = dated_files(path)?;
    // The largest date is the newest.
    let Some((_, newest)) = dated.pop() else {
        bail!("{} holds no <YYYY-MM-DD>.json results file", path.display());
    };
    Ok((newest, dated.pop().map(|(_, file)| file)))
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

/// Appends text to a file, creating it if needed.
fn append_file(path: &Path, text: &str) -> anyhow::Result<()> {
    use std::io::Write as _;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("could not open {}", path.display()))?;
    file.write_all(text.as_bytes())
        .with_context(|| format!("could not write {}", path.display()))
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
    fn a_directory_gives_its_newest_results_file_and_the_one_before() {
        let dir = WorkDir::create().unwrap();
        for name in [
            "2026-12-07.json",
            "2026-12-14.json",
            "notes.json",
            "2026-12-21.txt",
        ] {
            fs::write(dir.path().join(name), "{}").unwrap();
        }
        let (newest, previous) = results_files(dir.path()).unwrap();
        assert_eq!(newest, dir.path().join("2026-12-14.json"));
        assert_eq!(previous, Some(dir.path().join("2026-12-07.json")));

        let file = dir.path().join("2026-12-07.json");
        assert_eq!(results_files(&file).unwrap(), (file, None));
    }

    #[test]
    fn a_directory_without_results_is_an_error() {
        let dir = WorkDir::create().unwrap();
        fs::write(dir.path().join("latest.json"), "{}").unwrap();
        let error = results_files(dir.path()).unwrap_err();
        assert!(
            error.to_string().contains("no <YYYY-MM-DD>.json"),
            "{error}"
        );
    }

    #[test]
    fn a_lone_results_file_has_nothing_to_compare_with() {
        let dir = WorkDir::create().unwrap();
        fs::write(dir.path().join("2026-12-14.json"), "{}").unwrap();
        let (_, previous) = results_files(dir.path()).unwrap();
        assert_eq!(previous, None);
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
