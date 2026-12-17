//! The static site: plain HTML pages rendered from one results file and the
//! target catalog.
//!
//! The pages are built with `format!` rather than a template engine: there
//! are only a few kinds of page, and plain Rust keeps the escaping in one
//! place ([`escape`]) and the build free of extra dependencies. There is no
//! JavaScript; every page reads the same with scripts off, on a phone and in
//! a screen reader.

use std::collections::HashMap;
use std::fmt;
use std::fmt::Write as _;

use crate::catalog::{CatalogEntry, TargetCatalog, Tracking};
use crate::compare::{CellChange, Comparison};
use crate::diagnose::{Cause, Diagnosis};
use crate::history::{HISTORY_PAGE_PATH, RunSummary};
use crate::matrix::{PinnedCrate, ReleaseForToolchain, ResultsFile};
use crate::timestamp::{days_from_iso_date, iso_date_from_days};
use crate::toolchain::RustVersion;
use crate::{Outcome, ProbeResult, ResolveMode};

/// Appends formatted text to a `String`.
// Writing to a `String` cannot fail, so the `fmt::Result` carries nothing.
macro_rules! push {
    ($out:expr, $($arg:tt)*) => {{
        let _ = write!($out, $($arg)*);
    }};
}

mod toolchain_page;

pub use toolchain_page::toolchain_page_path;

/// The style sheet every page links to.
pub const STYLE_SHEET: &str = include_str!("site.css");

/// One sentence that describes the site to search engines and in link
/// previews.
const SITE_DESCRIPTION: &str = "Which Rust targets work, and which popular no_std crates still \
                                build on older Rust compilers. Checked every week.";

/// Where tierwatch's source code and issue tracker live.
const REPOSITORY_URL: &str = "https://github.com/romunac/tierwatch";

/// A site address for the sitemap: `https://`, a host, and a path that
/// ends in `/`, such as `https://romunac.github.io/tierwatch/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseUrl(String);

impl BaseUrl {
    /// The address as given.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::str::FromStr for BaseUrl {
    type Err = String;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let rest = input
            .strip_prefix("https://")
            .ok_or_else(|| format!("{input:?} must start with https://"))?;
        let host = rest.split('/').next().unwrap_or_default();
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '/' | '~');
        if host.is_empty() || !input.ends_with('/') || !rest.chars().all(plain) {
            return Err(format!(
                "{input:?} must be https://, a host and a path that ends in /, with no query, \
                 port or special characters"
            ));
        }
        Ok(BaseUrl(input.to_owned()))
    }
}

/// `sitemap.xml` for the HTML pages among `paths`, as served under `base`.
#[must_use]
pub fn sitemap(base: &BaseUrl, paths: &[&str], date: &str) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    // Pages are named by tierwatch in lower case, so an exact match is safe.
    let is_page = |p: &&&str| {
        std::path::Path::new(p)
            .extension()
            .is_some_and(|e| e == "html")
    };
    for path in paths.iter().filter(is_page) {
        // An index page is served at its directory's address.
        let path = path.strip_suffix("index.html").unwrap_or(path);
        push!(
            out,
            "<url><loc>{}{}</loc><lastmod>{}</lastmod></url>\n",
            escape(base.as_str()),
            escape(path),
            escape(date)
        );
    }
    out.push_str("</urlset>\n");
    out
}

/// File name of the style sheet in the site's root.
pub const STYLE_SHEET_PATH: &str = "style.css";

/// Directory, relative to the site's root, that holds the raw JSON files.
pub const DATA_DIR: &str = "data";

/// File name, in [`DATA_DIR`], of a copy of the newest results file. Its
/// address never changes, so scripts and other tools can read the newest
/// run without knowing its date.
pub const LATEST_RESULTS_FILE: &str = "latest.json";

/// File name of the target catalog in [`DATA_DIR`].
pub const CATALOG_FILE: &str = "targets.json";

/// One file of the site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// Path relative to the site's root, with `/` between directories.
    pub path: String,
    /// The file's contents.
    pub contents: String,
}

/// What one crate, target and toolchain cell says, combining both resolve
/// modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Verdict {
    /// Builds with the newest dependencies and with the MSRV-aware resolver.
    Builds,
    /// Fails with the newest dependencies but builds once Cargo picks
    /// dependency versions that declare support for the toolchain: a
    /// configuration fix, no downgrade by hand.
    BuildsWithFallback,
    /// Builds with the newest dependencies but not with the MSRV-aware
    /// resolver. Rare: it means an older dependency release is broken.
    BuildsNewestOnly,
    /// Fails in both modes.
    Fails,
    /// rustup has no standard library for this target on this toolchain.
    TargetUnavailable,
    /// A timeout, a runner problem, or a mode with no result left the answer
    /// open.
    Inconclusive,
    /// Neither mode has a result.
    NotRun,
}

impl Verdict {
    /// Every verdict, in the order the legend lists them.
    pub const ALL: [Verdict; 7] = [
        Verdict::Builds,
        Verdict::BuildsWithFallback,
        Verdict::BuildsNewestOnly,
        Verdict::Fails,
        Verdict::TargetUnavailable,
        Verdict::Inconclusive,
        Verdict::NotRun,
    ];

    /// Combines the results of the two resolve modes.
    #[must_use]
    pub fn of(latest: Option<&Outcome>, msrv_aware: Option<&Outcome>) -> Self {
        let unavailable = |o: Option<&Outcome>| matches!(o, Some(Outcome::TargetUnavailable));
        match (latest, msrv_aware) {
            (None, None) => Verdict::NotRun,
            _ if unavailable(latest) || unavailable(msrv_aware) => Verdict::TargetUnavailable,
            (Some(l), Some(m)) if l.is_pass() && m.is_pass() => Verdict::Builds,
            (Some(l), Some(m)) if l.blames_crate() && m.is_pass() => Verdict::BuildsWithFallback,
            (Some(l), Some(m)) if l.is_pass() && m.blames_crate() => Verdict::BuildsNewestOnly,
            (Some(l), Some(m)) if l.blames_crate() && m.blames_crate() => Verdict::Fails,
            _ => Verdict::Inconclusive,
        }
    }

    /// True when the crate builds in at least one mode.
    #[must_use]
    pub fn builds(self) -> bool {
        matches!(
            self,
            Verdict::Builds | Verdict::BuildsWithFallback | Verdict::BuildsNewestOnly
        )
    }

    /// True when the cell says something definite about the crate.
    #[must_use]
    pub fn is_known(self) -> bool {
        self.builds() || self == Verdict::Fails
    }

    /// Short text shown in a cell.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Builds => "Builds",
            Verdict::BuildsWithFallback => "Builds with MSRV-aware resolver",
            Verdict::BuildsNewestOnly => "Builds with newest dependencies only",
            Verdict::Fails => "Fails",
            Verdict::TargetUnavailable => "No standard library",
            Verdict::Inconclusive => "Inconclusive",
            Verdict::NotRun => "Not run",
        }
    }

    /// A symbol that repeats the label for sighted readers scanning a grid.
    /// It is hidden from screen readers, which read the label.
    #[must_use]
    pub fn symbol(self) -> &'static str {
        match self {
            Verdict::Builds => "✓",
            Verdict::BuildsWithFallback => "✓*",
            Verdict::BuildsNewestOnly => "✓†",
            Verdict::Fails => "✗",
            Verdict::TargetUnavailable => "–",
            Verdict::Inconclusive => "?",
            Verdict::NotRun => "·",
        }
    }

    /// One sentence for the legend.
    #[must_use]
    pub fn explanation(self) -> &'static str {
        match self {
            Verdict::Builds => {
                "cargo check passes with the newest dependency versions and with the MSRV-aware resolver."
            }
            Verdict::BuildsWithFallback => {
                "Fails with the newest dependency versions, but passes once Cargo picks versions \
                 that declare support for this compiler (incompatible-rust-versions = \"fallback\"). \
                 A configuration change fixes it; no manual downgrade is needed."
            }
            Verdict::BuildsNewestOnly => {
                "Passes with the newest dependency versions but fails with the MSRV-aware resolver, \
                 usually because an older dependency release is broken."
            }
            Verdict::Fails => {
                "Fails with both. You need an older release of the crate, or a newer compiler."
            }
            Verdict::TargetUnavailable => {
                "rustup ships no standard library for this target on this toolchain, so nothing \
                 can be checked."
            }
            Verdict::Inconclusive => {
                "A check timed out, hit a runner problem, or has no result in one mode. \
                 It says nothing against the crate."
            }
            Verdict::NotRun => "This week's run has no result for this cell.",
        }
    }

    /// CSS class of a cell with this verdict.
    #[must_use]
    pub fn css_class(self) -> &'static str {
        match self {
            Verdict::Builds => "v-builds",
            Verdict::BuildsWithFallback => "v-fallback",
            Verdict::BuildsNewestOnly => "v-newest-only",
            Verdict::Fails => "v-fails",
            Verdict::TargetUnavailable => "v-unavailable",
            Verdict::Inconclusive => "v-inconclusive",
            Verdict::NotRun => "v-not-run",
        }
    }
}

/// The oldest toolchain a crate builds on before the first failure, going
/// back from the newest.
///
/// `verdicts` holds one verdict per toolchain, newest first. Toolchains with
/// no definite verdict are skipped rather than ending the walk, so a timeout
/// on one toolchain does not hide a pass on an older one. Returns `None` if
/// the newest definite verdict is a failure or there is none.
#[must_use]
pub fn oldest_passing<'a>(verdicts: &[(&'a str, Verdict)]) -> Option<(&'a str, Verdict)> {
    let mut oldest = None;
    for &(toolchain, verdict) in verdicts {
        if !verdict.is_known() {
            continue;
        }
        if !verdict.builds() {
            break;
        }
        oldest = Some((toolchain, verdict));
    }
    oldest
}

/// A target or crate name that cannot be used as a file name on the site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteError {
    kind: &'static str,
    name: String,
}

impl fmt::Display for SiteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {:?} cannot be a page name; names may hold only \
             lowercase letters, digits, '.', '_' and '-', and may not start with '.'",
            self.kind, self.name
        )
    }
}

impl std::error::Error for SiteError {}

/// Escapes text for use in HTML, inside elements and quoted attributes.
#[must_use]
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// `{dir}/{name}.html`, if `name` can never leave its directory.
fn page_path(kind: &'static str, dir: &str, name: &str) -> Result<String, SiteError> {
    let safe = !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'));
    if safe {
        Ok(format!("{dir}/{name}.html"))
    } else {
        Err(SiteError {
            kind,
            name: name.to_owned(),
        })
    }
}

/// Path of a target's page, relative to the site's root.
///
/// # Errors
///
/// Fails if the triple holds anything but lowercase letters, digits, `.`,
/// `_` and `-`, or starts with `.`, so it can never leave its directory.
pub fn target_page_path(triple: &str) -> Result<String, SiteError> {
    page_path("target", "targets", triple)
}

/// Path of a crate's page, relative to the site's root.
///
/// # Errors
///
/// Fails on the same names as [`target_page_path`]. crates.io treats `-`
/// and `_` and upper and lower case as the same name, and every crate in
/// `config/crates.toml` is written in lower case.
pub fn crate_page_path(name: &str) -> Result<String, SiteError> {
    page_path("crate", "crates", name)
}

/// Path of the page that lists every crate.
pub const CRATES_PAGE_PATH: &str = "crates.html";

/// File name of a results file in [`DATA_DIR`].
#[must_use]
pub fn results_file_name(results: &ResultsFile) -> String {
    format!("{}.json", results.date)
}

/// Results looked up by crate, target, toolchain and mode.
pub(crate) struct Lookup<'a> {
    by_key: HashMap<(&'a str, &'a str, &'a str, ResolveMode), &'a ProbeResult>,
}

impl<'a> Lookup<'a> {
    pub(crate) fn new(results: &'a ResultsFile) -> Self {
        let by_key = results
            .results
            .iter()
            .map(|r| {
                (
                    (
                        r.crate_name.as_str(),
                        r.target.as_str(),
                        r.toolchain.as_str(),
                        r.mode,
                    ),
                    r,
                )
            })
            .collect();
        Lookup { by_key }
    }

    fn get(
        &self,
        krate: &str,
        target: &str,
        toolchain: &str,
        mode: ResolveMode,
    ) -> Option<&'a ProbeResult> {
        self.by_key.get(&(krate, target, toolchain, mode)).copied()
    }

    pub(crate) fn verdict(&self, krate: &str, target: &str, toolchain: &str) -> Verdict {
        let outcome = |mode| self.get(krate, target, toolchain, mode).map(|r| &r.outcome);
        Verdict::of(
            outcome(ResolveMode::Latest),
            outcome(ResolveMode::MsrvAware),
        )
    }
}

/// Renders every page of the site, the style sheet included. The raw JSON
/// files that the pages link to under [`DATA_DIR`] are the caller's to copy.
///
/// With `changes`, the front page also lists what changed since an earlier
/// run, as [`compare`](crate::compare::compare) found it.
///
/// # Errors
///
/// Fails if a build target's or crate's name cannot be a file name.
pub fn render(
    results: &ResultsFile,
    changes: Option<&Comparison>,
    catalog: &TargetCatalog,
) -> Result<Vec<Page>, SiteError> {
    render_pages(results, changes, catalog, &[])
}

/// Like [`render`], with the history of earlier runs: adds the history page
/// and says on each compiler page how long a failing crate has failed.
/// `history` is newest first and should include `results` itself, as
/// [`RunSummary::of`] summarises it.
///
/// # Errors
///
/// Fails if a build target's or crate's name cannot be a file name.
pub fn render_with_history(
    results: &ResultsFile,
    changes: Option<&Comparison>,
    catalog: &TargetCatalog,
    history: &[RunSummary],
) -> Result<Vec<Page>, SiteError> {
    let mut pages = render_pages(results, changes, catalog, history)?;
    pages.push(render_history(history, results)?);
    Ok(pages)
}

fn render_pages(
    results: &ResultsFile,
    changes: Option<&Comparison>,
    catalog: &TargetCatalog,
    history: &[RunSummary],
) -> Result<Vec<Page>, SiteError> {
    let lookup = Lookup::new(results);
    let entries: HashMap<&str, &CatalogEntry> = catalog
        .targets
        .iter()
        .map(|e| (e.info.triple.as_str(), e))
        .collect();

    let mut pages = vec![
        Page {
            path: "index.html".to_owned(),
            contents: render_index(results, changes, catalog, &entries, &lookup)?,
        },
        Page {
            path: STYLE_SHEET_PATH.to_owned(),
            contents: STYLE_SHEET.to_owned(),
        },
    ];
    for triple in &results.targets {
        pages.push(Page {
            path: target_page_path(triple)?,
            contents: render_target(
                results,
                triple,
                entries.get(triple.as_str()).copied(),
                &lookup,
            )?,
        });
    }
    for toolchain in &results.toolchains {
        pages.push(Page {
            path: toolchain_page_path(toolchain)?,
            contents: toolchain_page::render_toolchain(
                results, toolchain, &entries, &lookup, history,
            )?,
        });
    }
    pages.push(Page {
        path: CRATES_PAGE_PATH.to_owned(),
        contents: render_crate_list(results, &lookup)?,
    });
    for krate in &results.crates {
        pages.push(Page {
            path: crate_page_path(&krate.name)?,
            contents: render_crate(results, krate, &lookup, history)?,
        });
    }
    Ok(pages)
}

/// Renders the history page: one row per run, newest first. `latest` is
/// the run the rest of the site shows; crate names link to its crate pages.
///
/// # Errors
///
/// Fails if a crate's name cannot be a file name.
pub fn render_history(runs: &[RunSummary], latest: &ResultsFile) -> Result<Page, SiteError> {
    let mut body = format!(
        "<h1>History</h1>\n\
         <p class=\"lead\">Every weekly run, newest first: how many checks passed, how many \
         crates build on every build target with each compiler, and which crates fail \
         somewhere. The front page shows the newest run in full.</p>\n\
         <div class=\"table-wrap\" role=\"region\" aria-labelledby=\"history-caption\" tabindex=\"0\">\n\
         <table class=\"grid\">\n\
         <caption id=\"history-caption\">{count} weekly run{s}</caption>\n\
         <thead><tr><th scope=\"col\">Run</th><th scope=\"col\">Checks passed</th>\
         <th scope=\"col\">Build on every target</th><th scope=\"col\">Fail somewhere</th></tr></thead>\n<tbody>\n",
        count = runs.len(),
        s = if runs.len() == 1 { "" } else { "s" },
    );
    for run in runs {
        let date = escape(&run.date);
        let run_cell = if run.date == latest.date {
            format!("<a href=\"index.html\"><time datetime=\"{date}\">{date}</time></a>")
        } else {
            format!("<time datetime=\"{date}\">{date}</time>")
        };
        let mut open = String::new();
        if run.checks_with_result < run.expected_checks {
            push!(
                open,
                "<br><span class=\"desc\">{} without a result</span>",
                thousands(run.expected_checks - run.checks_with_result)
            );
        }
        let per_toolchain: Vec<String> = run
            .toolchains
            .iter()
            .map(|t| {
                format!(
                    "Rust {}: {} of {}",
                    escape(&t.toolchain),
                    t.builds_everywhere,
                    run.crates
                )
            })
            .collect();
        let mut failing = Vec::new();
        for name in run.failing_crates() {
            if latest.crates.iter().any(|c| c.name == name) {
                failing.push(format!(
                    "<a href=\"{}\">{}</a>",
                    crate_page_path(name)?,
                    escape(name)
                ));
            } else {
                failing.push(escape(name));
            }
        }
        push!(
            body,
            "<tr><th scope=\"row\">{run_cell}</th><td>{passed} of {expected}{open}</td>\
             <td>{per_toolchain}</td><td>{failing}</td></tr>\n",
            passed = thousands(run.passed),
            expected = thousands(run.expected_checks),
            per_toolchain = per_toolchain.join("<br>"),
            failing = if failing.is_empty() {
                "None".to_owned()
            } else {
                failing.join(", ")
            },
        );
    }
    body.push_str("</tbody>\n</table>\n</div>\n");
    push!(
        body,
        "<p class=\"note\">The same numbers as JSON: <a href=\"{DATA_DIR}/{history}\">{DATA_DIR}/{history}</a>. \
         Every results file is kept on the repository’s <code>data</code> branch.</p>\n",
        history = crate::history::HISTORY_FILE,
    );
    Ok(Page {
        path: HISTORY_PAGE_PATH.to_owned(),
        contents: layout(
            "History | tierwatch",
            "Every weekly tierwatch run: how many Rust build checks passed and which no_std \
             crates failed somewhere.",
            "",
            latest,
            &body,
        ),
    })
}

/// Wraps a page body in the shared HTML skeleton. `root` is the relative
/// path from the page to the site's root, such as `""` or `"../"`.
/// `description` is the page's one-sentence summary for search engines and
/// link previews, as plain text.
fn layout(title: &str, description: &str, root: &str, results: &ResultsFile, body: &str) -> String {
    let title = escape(title);
    let description = escape(description);
    let date = escape(&results.date);
    let results_href = format!("{root}{DATA_DIR}/{}", escape(&results_file_name(results)));
    format!(
        r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<meta name="description" content="{description}">
<meta property="og:type" content="website">
<meta property="og:site_name" content="tierwatch">
<meta property="og:title" content="{title}">
<meta property="og:description" content="{description}">
<meta name="twitter:card" content="summary">
<link rel="stylesheet" href="{root}{STYLE_SHEET_PATH}">
<link rel="icon" href="data:,">
</head>
<body>
<a class="skip" href="#main">Skip to the results</a>
<header class="site">
<p class="name"><a href="{root}index.html">tierwatch</a></p>
<p class="tagline">Rust target support and old-compiler builds, checked weekly</p>
<nav aria-label="Site"><a href="{root}index.html#targets">Targets</a> <a href="{root}index.html#toolchains">Compilers</a> <a href="{root}{CRATES_PAGE_PATH}">Crates</a> <a href="{root}{HISTORY_PAGE_PATH}">History</a> <a href="{root}index.html#check">Check your project</a></nav>
</header>
<main id="main">
{body}
</main>
<footer class="site">
<p>Results of the weekly run of <time datetime="{date}">{date}</time>. Raw data: <a href="{results_href}">results</a> and <a href="{root}{DATA_DIR}/{CATALOG_FILE}">target catalog</a> (JSON); <a href="{root}{DATA_DIR}/{LATEST_RESULTS_FILE}">{DATA_DIR}/{LATEST_RESULTS_FILE}</a> always holds the newest run.</p>
<p>tierwatch is open source under MIT OR Apache-2.0: <a href="{REPOSITORY_URL}">source code</a>, and a form to <a href="{REPOSITORY_URL}/issues/new?template=wrong-result.yml">report a wrong result</a>. The results data is public domain under <a href="https://creativecommons.org/publicdomain/zero/1.0/">CC0 1.0</a>. tierwatch runs <code>cargo check</code> only: it does not link, test or run anything.</p>
</footer>
</body>
</html>
"##
    )
}

/// "std", "core + alloc" and so on, from the catalog's metadata.
fn library_text(entry: Option<&CatalogEntry>) -> String {
    let Some(entry) = entry else {
        return "Unknown".to_owned();
    };
    match (&entry.info.standard_library_support, entry.info.std) {
        (Some(support), _) if !support.supported.is_empty() => support.supported.join(" + "),
        (_, Some(true)) => "std".to_owned(),
        (_, Some(false)) => "core".to_owned(),
        _ => "Unknown".to_owned(),
    }
}

fn yes_no(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "Yes",
        Some(false) => "No",
        None => "Unknown",
    }
}

fn tier_text(entry: Option<&CatalogEntry>) -> String {
    entry
        .and_then(|e| e.info.tier)
        .map_or_else(|| "Unknown".to_owned(), |tier| tier.to_string())
}

/// True when the catalog says the toolchain does not know the target. A
/// target missing from the catalog is not held against any toolchain.
fn unknown_to(entry: Option<&CatalogEntry>, toolchain: &str) -> bool {
    entry.is_some_and(|e| !e.known_by.iter().any(|t| t == toolchain))
}

/// Column headers for the toolchains, each linking to its compiler page.
/// `root` is the relative path from the page to the site's root.
fn toolchain_headers(toolchains: &[String], root: &str) -> String {
    let mut out = String::new();
    for toolchain in toolchains {
        match toolchain_page_path(toolchain) {
            Ok(page) => push!(
                out,
                r#"<th scope="col"><a href="{root}{page}">Rust {}</a></th>"#,
                escape(toolchain)
            ),
            // render() refuses such a toolchain before any table is drawn.
            Err(_) => push!(out, r#"<th scope="col">Rust {}</th>"#, escape(toolchain)),
        }
    }
    out
}

/// A count with a comma between thousands, such as `4,278`, for reading.
#[must_use]
pub fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The summary cell of one build target and toolchain on the index page.
fn build_summary_cell(
    results: &ResultsFile,
    lookup: &Lookup<'_>,
    entry: Option<&CatalogEntry>,
    triple: &str,
    toolchain: &str,
) -> String {
    let verdicts: Vec<Verdict> = results
        .crates
        .iter()
        .map(|c| lookup.verdict(&c.name, triple, toolchain))
        .collect();
    let total = verdicts.len();
    let builds = verdicts.iter().filter(|v| v.builds()).count();
    let known = verdicts.iter().filter(|v| v.is_known()).count();
    let unavailable = verdicts
        .iter()
        .filter(|v| **v == Verdict::TargetUnavailable)
        .count();

    let (class, text) = if verdicts.iter().all(|v| *v == Verdict::NotRun) {
        if unknown_to(entry, toolchain) {
            ("v-unavailable", "Not in this toolchain".to_owned())
        } else {
            (
                Verdict::NotRun.css_class(),
                Verdict::NotRun.label().to_owned(),
            )
        }
    } else if total > 0 && unavailable == total {
        (
            Verdict::TargetUnavailable.css_class(),
            Verdict::TargetUnavailable.label().to_owned(),
        )
    } else {
        let class = if builds == total {
            Verdict::Builds.css_class()
        } else if builds == known {
            // Every definite answer is a build; the rest are open.
            Verdict::Inconclusive.css_class()
        } else {
            Verdict::BuildsWithFallback.css_class()
        };
        let mut text = format!("{builds} of {total} build");
        if known < total {
            push!(text, ", {} open", total - known);
        }
        (class, text)
    };
    format!(r#"<td class="{class}">{}</td>"#, escape(&text))
}

fn render_index(
    results: &ResultsFile,
    changes: Option<&Comparison>,
    catalog: &TargetCatalog,
    entries: &HashMap<&str, &CatalogEntry>,
    lookup: &Lookup<'_>,
) -> Result<String, SiteError> {
    let mut body = String::new();
    let checks_done = results.expected_checks - results.missing.len();
    let passed = results.summary.get("pass").copied().unwrap_or(0);
    push!(
        body,
        "<h1>tierwatch</h1>\n\
         <p class=\"lead\">Which Rust targets work, and which popular <code>no_std</code> crates \
         still build on the compiler you pinned. Every week, {crates} crates are checked with \
         <code>cargo check</code> on {targets} targets and {toolchains} stable toolchains.</p>\n\
         <p>Run of <time datetime=\"{date}\">{date}</time>: {checks_done} of {expected} checks \
         have a result, and {passed} of those pass.",
        crates = results.crates.len(),
        targets = results.targets.len(),
        toolchains = results.toolchains.len(),
        date = escape(&results.date),
        checks_done = thousands(checks_done),
        passed = thousands(passed),
        expected = thousands(results.expected_checks),
    );
    if !results.missing.is_empty() {
        push!(
            body,
            " {} checks have no result this week and show as “{}”.",
            thousands(results.missing.len()),
            Verdict::NotRun.label()
        );
    }
    body.push_str("</p>\n");
    if let Some(next) = next_monday(&results.date) {
        push!(
            body,
            "<p class=\"note\">The checks run every Monday; the next run is due on \
             <time datetime=\"{next}\">{next}</time>.</p>\n"
        );
    }

    if let Some(changes) = changes {
        body.push_str(&changes_html(results, changes)?);
    }
    body.push_str(&targets_table(results, catalog, entries, lookup)?);
    push!(
        body,
        "<p class=\"note\">Tier, standard library and host tools come from \
         <code>{}</code>. “Not in this toolchain” means that compiler’s \
         <code>rustc --print target-list</code> does not list the target, for example because it \
         was added or renamed later. See also the official \
         <a href=\"https://doc.rust-lang.org/rustc/platform-support.html\">platform support</a> page.</p>\n",
        escape(&catalog.nightly)
    );

    body.push_str(&toolchains_html(results, lookup)?);
    body.push_str(&check_project_html());
    body.push_str(&legend_html());
    body.push_str(
        "<h2 id=\"scope\">Not covered in version 1</h2>\n<ul>\n\
         <li>Tier 3 targets: they need nightly and <code>-Zbuild-std</code>.</li>\n\
         <li>Linking, running tests or running code: every check is <code>cargo check</code>.</li>\n\
         <li>Feature combinations: crates are checked with default features on Linux and \
         <code>default-features = false</code> on bare-metal targets.</li>\n\
         <li>Crates tied to one architecture, such as <code>cortex-m</code>, because every crate is \
         checked on every target.</li>\n</ul>\n",
    );
    Ok(layout(
        "tierwatch: Rust target support and old-compiler builds",
        SITE_DESCRIPTION,
        "",
        results,
        &body,
    ))
}

/// The newest stable Rust that was out on the run's date by the release
/// schedule, when it is newer than every toolchain the run checked. A run
/// date or toolchain that does not parse never claims a newer release.
#[must_use]
pub fn newer_stable_than_checked(results: &ResultsFile) -> Option<RustVersion> {
    let newest_out = RustVersion::newest_stable_on(days_from_iso_date(&results.date)?)?;
    let checked = results
        .toolchains
        .iter()
        .map(|t| t.parse::<RustVersion>().ok())
        .collect::<Option<Vec<_>>>()?;
    let newest_checked = checked.iter().map(|v| v.release()).max()?;
    (newest_out.release() > newest_checked).then_some(newest_out)
}

/// When a toolchain came out, as `YYYY-MM-DD`, if it parses.
fn release_date(toolchain: &str) -> Option<String> {
    toolchain
        .parse::<RustVersion>()
        .ok()?
        .release_day()
        .map(iso_date_from_days)
}

/// "about 17 months", or "3 weeks" for a recent release: how long before the
/// run's date the toolchain came out. `None` if either date is unknown or
/// the release is after the run.
fn age_at_run(results: &ResultsFile, toolchain: &str) -> Option<String> {
    let released = toolchain.parse::<RustVersion>().ok()?.release_day()?;
    let run = days_from_iso_date(&results.date)?;
    let days = run.checked_sub(released)?;
    Some(if days < 60 {
        let weeks = days / 7;
        if weeks == 1 {
            "1 week".to_owned()
        } else {
            format!("{weeks} weeks")
        }
    } else {
        // Rounded to the nearest month of 365.25 / 12 days.
        format!("about {} months", (days * 400 + 6_088) / 12_175)
    })
}

/// The front page's list of toolchains, each with how many crates build on
/// every build target and a link to its page.
/// The front page's section on checking a project's own `Cargo.lock`.
fn check_project_html() -> String {
    format!(
        "<h2 id=\"check\">Check your own project</h2>\n\
         <p><code>tierwatch lockfile</code> reads your project’s <code>Cargo.lock</code> and says, \
         for each crate in it that tierwatch checks, whether it builds on your compiler and \
         targets, and which release to try if it does not. Run it in your project’s \
         directory:</p>\n\
         <pre><code>cargo install --git {REPOSITORY_URL} --locked tierwatch\n\
         tierwatch lockfile --target thumbv7em-none-eabihf</code></pre>\n\
         <p>It takes the compiler from your <code>rust-toolchain.toml</code>, or else the \
         <code>rust-version</code> in your <code>Cargo.toml</code>; <code>--toolchain 1.88</code> \
         names one yourself. With <code>--deny-failures</code> it fails a CI job when a crate at \
         your locked version fails. More in the \
         <a href=\"{REPOSITORY_URL}#quick-start-check-your-own-project\">README</a>.</p>\n"
    )
}

fn toolchains_html(results: &ResultsFile, lookup: &Lookup<'_>) -> Result<String, SiteError> {
    let mut out = String::from(
        "<h2 id=\"toolchains\">Pinned on an older compiler?</h2>\n\
         <p>Each compiler has a page with the crates that fail with it, on which targets, why, \
         and which release to try instead.</p>\n",
    );
    if let Some(newer) = newer_stable_than_checked(results) {
        let released = release_date(&newer.to_string()).unwrap_or_default();
        push!(
            out,
            "<p class=\"note\">Rust {newer} came out on <time datetime=\"{released}\">{released}</time>, \
             after the newest compiler this run checked. The checked compilers are set in \
             <code>config/toolchains.toml</code> and move forward by hand after each \
             release.</p>\n"
        );
    }
    out.push_str("<ul class=\"changes\">\n");
    for toolchain in &results.toolchains {
        let everywhere = results
            .crates
            .iter()
            .filter(|c| {
                results
                    .targets
                    .iter()
                    .all(|t| lookup.verdict(&c.name, t, toolchain) == Verdict::Builds)
            })
            .count();
        push!(
            out,
            "<li><a href=\"{page}\">Rust {name}</a>{released}: {everywhere} of {count} crates \
             build on every build target</li>\n",
            page = toolchain_page_path(toolchain)?,
            name = escape(toolchain),
            released = release_date(toolchain).map_or_else(String::new, |date| format!(
                " (released <time datetime=\"{date}\">{date}</time>)"
            )),
            count = results.crates.len(),
        );
    }
    out.push_str("</ul>\n");
    Ok(out)
}

/// The first Monday after `date`, as `YYYY-MM-DD`: when the weekly run
/// after the one dated `date` is due. `None` if `date` is not a date.
fn next_monday(date: &str) -> Option<String> {
    let day = days_from_iso_date(date)?;
    // 1970-01-01 was a Thursday, so day 4 was the first Monday.
    let weekday_from_monday = (day + 3) % 7;
    Some(iso_date_from_days(day + 7 - weekday_from_monday))
}

/// The "Changes since" section of the front page.
fn changes_html(results: &ResultsFile, changes: &Comparison) -> Result<String, SiteError> {
    let date = escape(&changes.previous_date);
    let mut out =
        format!("<h2 id=\"changes\">Changes since <time datetime=\"{date}\">{date}</time></h2>\n");
    if changes.newly_failing.is_empty() && changes.newly_building.is_empty() {
        push!(
            out,
            "<p>No crate went from building to failing, or back, on any target and toolchain \
             that both runs checked.</p>\n"
        );
    }
    for (cells, heading, verb) in [
        (&changes.newly_failing, "Newly failing", "fails"),
        (&changes.newly_building, "Newly building", "builds"),
    ] {
        if cells.is_empty() {
            continue;
        }
        push!(out, "<h3>{heading}</h3>\n<ul class=\"changes\">\n");
        for group in group_changes(cells) {
            out.push_str(&change_item(results, changes, &group, verb)?);
        }
        out.push_str("</ul>\n");
    }
    if !changes.new_versions.is_empty() {
        out.push_str("<h3>New releases checked</h3>\n<ul class=\"changes\">\n");
        for version in &changes.new_versions {
            push!(
                out,
                "<li><a href=\"{page}\">{name}</a> {before} → {after}</li>\n",
                page = crate_page_path(&version.crate_name)?,
                name = escape(&version.crate_name),
                before = escape(&version.before),
                after = escape(&version.after),
            );
        }
        out.push_str("</ul>\n");
    }
    Ok(out)
}

/// Groups changed cells by crate and toolchain, keeping their order.
fn group_changes(cells: &[CellChange]) -> Vec<Vec<&CellChange>> {
    let mut groups: Vec<Vec<&CellChange>> = Vec::new();
    for cell in cells {
        match groups
            .iter_mut()
            .find(|g| g[0].crate_name == cell.crate_name && g[0].toolchain == cell.toolchain)
        {
            Some(group) => group.push(cell),
            None => groups.push(vec![cell]),
        }
    }
    groups
}

/// One crate and toolchain's changed cells as a list item.
fn change_item(
    results: &ResultsFile,
    changes: &Comparison,
    group: &[&CellChange],
    verb: &str,
) -> Result<String, SiteError> {
    let first = group[0];
    let version = results
        .crates
        .iter()
        .find(|c| c.name == first.crate_name)
        .map_or_else(String::new, |c| format!(" {}", escape(&c.version)));
    let was = changes
        .previous_version(&first.crate_name)
        .map_or_else(String::new, |v| {
            format!(" (last run checked {})", escape(v))
        });
    let targets = if group.len() == results.targets.len() {
        format!("all {} build targets", group.len())
    } else {
        let mut names = Vec::with_capacity(group.len());
        for cell in group {
            names.push(format!(
                "<a href=\"{}\">{}</a>",
                target_page_path(&cell.target)?,
                escape(&cell.target)
            ));
        }
        names.join(", ")
    };
    Ok(format!(
        "<li><a href=\"{page}\">{name}</a>{version} on Rust {toolchain} now {verb} on \
         {targets}{was}.</li>\n",
        page = crate_page_path(&first.crate_name)?,
        name = escape(&first.crate_name),
        toolchain = escape(&first.toolchain),
    ))
}

/// The target table: build targets first, in config order, then the
/// targets shown for their metadata only.
fn targets_table(
    results: &ResultsFile,
    catalog: &TargetCatalog,
    entries: &HashMap<&str, &CatalogEntry>,
    lookup: &Lookup<'_>,
) -> Result<String, SiteError> {
    let mut body = String::new();
    let toolchain_count = results.toolchains.len();
    push!(
        body,
        "<h2 id=\"targets\">Targets</h2>\n\
         <p>Each Rust column counts the {} crates that build on that target with that compiler. \
         Pick a target to see every crate.</p>\n\
         <div class=\"table-wrap\" role=\"region\" aria-labelledby=\"targets-caption\" tabindex=\"0\">\n\
         <table class=\"grid\">\n\
         <caption id=\"targets-caption\">Tracked targets, their support tier and crate builds per toolchain</caption>\n\
         <thead><tr><th scope=\"col\">Target</th><th scope=\"col\">Tier</th>\
         <th scope=\"col\">Standard library</th><th scope=\"col\">Host tools</th>{}</tr></thead>\n<tbody>\n",
        results.crates.len(),
        toolchain_headers(&results.toolchains, "")
    );
    for triple in &results.targets {
        let entry = entries.get(triple.as_str()).copied();
        let page = target_page_path(triple)?;
        push!(
            body,
            "<tr><th scope=\"row\"><a href=\"{page}\">{name}</a>{description}</th>\
             <td>{tier}</td><td>{library}</td><td>{host}</td>",
            name = escape(triple),
            description = description_html(entry),
            tier = escape(&tier_text(entry)),
            library = escape(&library_text(entry)),
            host = yes_no(entry.and_then(|e| e.info.host_tools)),
        );
        for toolchain in &results.toolchains {
            body.push_str(&build_summary_cell(
                results, lookup, entry, triple, toolchain,
            ));
        }
        body.push_str("</tr>\n");
    }
    let metadata_only: Vec<&CatalogEntry> = catalog
        .targets
        .iter()
        .filter(|e| e.tracked == Some(Tracking::MetadataOnly))
        .collect();
    if !metadata_only.is_empty() {
        push!(
            body,
            "<tr><th scope=\"rowgroup\" colspan=\"{}\" class=\"group\">Metadata only: no crate builds, \
             rustup ships no standard library for these targets</th></tr>\n",
            4 + toolchain_count
        );
        for entry in metadata_only {
            push!(
                body,
                "<tr><th scope=\"row\">{name}{description}</th><td>{tier}</td>\
                 <td>{library}</td><td>{host}</td>",
                name = escape(&entry.info.triple),
                description = description_html(Some(entry)),
                tier = escape(&tier_text(Some(entry))),
                library = escape(&library_text(Some(entry))),
                host = yes_no(entry.info.host_tools),
            );
            for toolchain in &results.toolchains {
                let (class, text) = if unknown_to(Some(entry), toolchain) {
                    ("v-unavailable", "Not in this toolchain")
                } else {
                    ("v-not-run", "Known to rustc")
                };
                push!(body, r#"<td class="{class}">{text}</td>"#);
            }
            body.push_str("</tr>\n");
        }
    }
    body.push_str("</tbody>\n</table>\n</div>\n");
    Ok(body)
}

fn description_html(entry: Option<&CatalogEntry>) -> String {
    entry
        .and_then(|e| e.info.description.as_deref())
        .map(|d| format!(r#"<span class="desc">{}</span>"#, escape(d)))
        .unwrap_or_default()
}

fn legend_html() -> String {
    let mut out = String::from(
        "<h2 id=\"legend\">How to read the results</h2>\n\
         <p>Every crate is checked twice on each target and toolchain: once with the newest \
         versions of its dependencies, and once with Cargo’s Rust-version-aware resolver \
         (<code>incompatible-rust-versions = \"fallback\"</code>), which prefers dependency \
         versions that declare support for the compiler. Each cell combines the two:</p>\n<dl class=\"legend\">\n",
    );
    for verdict in Verdict::ALL {
        push!(
            out,
            "<dt><span class=\"chip {class}\"><span aria-hidden=\"true\">{symbol}</span> {label}</span></dt>\
             <dd>{explanation}</dd>\n",
            class = verdict.css_class(),
            symbol = verdict.symbol(),
            label = verdict.label(),
            explanation = escape(verdict.explanation()),
        );
    }
    out.push_str(
        "</dl>\n<p>Only “Fails” counts against a crate. The compiler is told to try every crate \
         even if the crate declares a newer <code>rust-version</code>, so a pass means the code \
         really compiles; the declared version is shown next to each crate.</p>\n",
    );
    out
}

/// The "At a glance" section of a target page: every crate that fails
/// here, grouped by why, with the compilers it fails with. A crate whose
/// declared `rust-version` rules a compiler out is grouped as such, whatever
/// its first error, because that is the fix a reader needs to know.
fn glance_html(results: &ResultsFile, triple: &str, lookup: &Lookup<'_>) -> String {
    const DECLARES_NEWER: &str = "Declares a newer Rust than the compiler";
    // Group label, then crates in config order with their failing compilers.
    let mut groups: Vec<(&str, Vec<FailingCrate<'_>>)> = Vec::new();
    for krate in &results.crates {
        for toolchain in &results.toolchains {
            if lookup.verdict(&krate.name, triple, toolchain) != Verdict::Fails {
                continue;
            }
            let diagnosis = ResolveMode::ALL.into_iter().find_map(|mode| {
                lookup
                    .get(&krate.name, triple, toolchain, mode)
                    .and_then(Diagnosis::of)
            });
            let label = match diagnosis {
                Some(d) if d.declared_newer.is_some() => DECLARES_NEWER,
                Some(d) => d.cause.short_label(),
                None => Cause::Unrecognised.short_label(),
            };
            let index = groups
                .iter()
                .position(|(l, _)| *l == label)
                .unwrap_or_else(|| {
                    groups.push((label, Vec::new()));
                    groups.len() - 1
                });
            let group = &mut groups[index].1;
            match group.iter_mut().find(|(k, _)| k.name == krate.name) {
                Some((_, toolchains)) => toolchains.push(toolchain),
                None => group.push((krate, vec![toolchain])),
            }
        }
    }

    let mut out = String::from("<h2 id=\"glance\">At a glance</h2>\n");
    if groups.is_empty() {
        out.push_str(
            "<p>No crate fails here: every crate with a definite result builds with every \
             checked compiler.</p>\n",
        );
        return out;
    }
    out.push_str("<ul class=\"changes\">\n");
    for (label, crates) in groups {
        let mut names = Vec::with_capacity(crates.len());
        for (krate, toolchains) in crates {
            let compilers = if toolchains.len() == results.toolchains.len() {
                "every compiler".to_owned()
            } else {
                let list: Vec<String> = toolchains.iter().map(|t| escape(t)).collect();
                format!("Rust {}", list.join(", "))
            };
            names.push(format!(
                "<a href=\"#{id}\">{name}</a> ({compilers})",
                id = escape(&detail_id(&krate.name, toolchains[0])),
                name = escape(&krate.name),
            ));
        }
        push!(
            out,
            "<li><strong>{}:</strong> {}</li>\n",
            escape(label),
            names.join(", ")
        );
    }
    out.push_str("</ul>\n");
    out
}

/// A crate that fails on one target, with the compilers it fails with.
type FailingCrate<'a> = (&'a PinnedCrate, Vec<&'a str>);

/// The anchor of a crate and toolchain's failure details on a target page.
fn detail_id(krate: &str, toolchain: &str) -> String {
    format!("detail-{krate}-{toolchain}")
}

fn render_target(
    results: &ResultsFile,
    triple: &str,
    entry: Option<&CatalogEntry>,
    lookup: &Lookup<'_>,
) -> Result<String, SiteError> {
    let name = escape(triple);
    let mut body = format!(
        "<p class=\"crumbs\"><a href=\"../index.html#targets\">All targets</a></p>\n<h1>{name}</h1>\n"
    );
    if let Some(description) = entry.and_then(|e| e.info.description.as_deref()) {
        push!(body, "<p class=\"lead\">{}</p>\n", escape(description));
    }
    let default_features = results
        .results
        .iter()
        .find(|r| r.target == triple)
        .map(|r| r.default_features);
    let known_by = entry.map_or_else(
        || "Unknown".to_owned(),
        |e| {
            if e.known_by.is_empty() {
                "None of the checked toolchains".to_owned()
            } else {
                e.known_by
                    .iter()
                    .map(|t| format!("Rust {t}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        },
    );
    push!(
        body,
        "<dl class=\"facts\">\n<dt>Tier</dt><dd>{tier}</dd>\n\
         <dt>Standard library</dt><dd>{library}</dd>\n\
         <dt>Host tools</dt><dd>{host}</dd>\n\
         <dt>Listed by</dt><dd>{known_by}</dd>\n\
         <dt>Default features</dt><dd>{features}</dd>\n</dl>\n",
        tier = escape(&tier_text(entry)),
        library = escape(&library_text(entry)),
        host = yes_no(entry.and_then(|e| e.info.host_tools)),
        known_by = escape(&known_by),
        features = match default_features {
            Some(true) => "On",
            Some(false) => "Off (<code>default-features = false</code>)",
            None => "Not checked yet",
        },
    );

    body.push_str(&glance_html(results, triple, lookup));

    let columns = 3 + results.toolchains.len() + 1;
    push!(
        body,
        "<h2 id=\"crates\">Crates</h2>\n\
         <p>Each cell combines both resolve modes; <a href=\"../index.html#legend\">how to read \
         the results</a>. “Oldest passing” is the oldest checked toolchain the crate builds on, \
         going back from the newest until the first failure.</p>\n\
         <div class=\"table-wrap\" role=\"region\" aria-labelledby=\"crates-caption\" tabindex=\"0\">\n\
         <table class=\"grid\">\n\
         <caption id=\"crates-caption\">Build results of {count} crates for {name}, by toolchain</caption>\n\
         <thead><tr><th scope=\"col\">Crate</th><th scope=\"col\">Version</th>\
         <th scope=\"col\">Declared Rust</th>{headers}<th scope=\"col\">Oldest passing</th></tr></thead>\n",
        count = results.crates.len(),
        headers = toolchain_headers(&results.toolchains, "../"),
    );

    let mut details = String::new();
    let mut group: Option<&str> = None;
    for krate in &results.crates {
        if group != Some(krate.group.as_str()) {
            if group.is_some() {
                body.push_str("</tbody>\n");
            }
            push!(
                body,
                "<tbody>\n<tr><th scope=\"rowgroup\" colspan=\"{columns}\" class=\"group\">{}</th></tr>\n",
                escape(&krate.group)
            );
            group = Some(krate.group.as_str());
        }
        body.push_str(&crate_row(results, triple, krate, lookup, &mut details)?);
    }
    if group.is_some() {
        body.push_str("</tbody>\n");
    }
    body.push_str("</table>\n</div>\n");

    body.push_str("<h2 id=\"details\">Failures and open checks</h2>\n");
    if details.is_empty() {
        body.push_str("<p>None: every checked crate builds in both modes.</p>\n");
    } else {
        body.push_str(
            "<p>The first compiler error, or what stopped the check, for every cell that is not \
             a plain build.</p>\n<ul class=\"details\">\n",
        );
        body.push_str(&details);
        body.push_str("</ul>\n");
    }
    Ok(layout(
        &format!("{triple} | tierwatch"),
        &target_description(results, triple, entry),
        "../",
        results,
        &body,
    ))
}

fn crate_row(
    results: &ResultsFile,
    triple: &str,
    krate: &PinnedCrate,
    lookup: &Lookup<'_>,
    details: &mut String,
) -> Result<String, SiteError> {
    let name = escape(&krate.name);
    let version = escape(&krate.version);
    let mut row = format!(
        "<tr><th scope=\"row\"><a href=\"../{page}\">{name}</a></th>\
         <td>{version}</td><td>{declared}</td>",
        page = crate_page_path(&krate.name)?,
        declared = declared_text(krate),
    );

    let mut verdicts = Vec::with_capacity(results.toolchains.len());
    for toolchain in &results.toolchains {
        let verdict = lookup.verdict(&krate.name, triple, toolchain);
        verdicts.push((toolchain.as_str(), verdict));
        let chip = chip(verdict);
        let needs_detail = !matches!(
            verdict,
            Verdict::Builds | Verdict::NotRun | Verdict::TargetUnavailable
        );
        if needs_detail {
            let id = escape(&detail_id(&krate.name, toolchain));
            push!(
                row,
                r##"<td class="{}"><a href="#{id}">{chip}</a></td>"##,
                verdict.css_class()
            );
            details.push_str(&detail_item(
                &id, results, triple, krate, toolchain, verdict, lookup,
            ));
        } else {
            push!(row, r#"<td class="{}">{chip}</td>"#, verdict.css_class());
        }
    }

    push!(row, "<td>{}</td></tr>\n", oldest_text(&verdicts));
    Ok(row)
}

/// The "Oldest passing" cell's text, as escaped HTML.
fn oldest_text(verdicts: &[(&str, Verdict)]) -> String {
    match oldest_passing(verdicts) {
        Some((toolchain, Verdict::BuildsWithFallback)) => {
            format!("Rust {} (MSRV-aware)", escape(toolchain))
        }
        Some((toolchain, _)) => format!("Rust {}", escape(toolchain)),
        None if verdicts.iter().any(|(_, v)| v.is_known()) => "None".to_owned(),
        None => "Unknown".to_owned(),
    }
}

fn detail_item(
    id: &str,
    results: &ResultsFile,
    triple: &str,
    krate: &PinnedCrate,
    toolchain: &str,
    verdict: Verdict,
    lookup: &Lookup<'_>,
) -> String {
    let mut item = format!(
        "<li id=\"{id}\"><p><strong>{} {}</strong> on Rust {}</p>\n<ul>\n",
        escape(&krate.name),
        escape(&krate.version),
        escape(toolchain)
    );
    let mut diagnosis = None;
    for (mode, label) in [
        (ResolveMode::Latest, "Newest dependencies"),
        (ResolveMode::MsrvAware, "MSRV-aware resolver"),
    ] {
        let result = lookup.get(&krate.name, triple, toolchain, mode);
        let text = result.map_or_else(|| "no result".to_owned(), |r| outcome_text(&r.outcome));
        push!(item, "<li>{label}: {text}</li>\n");
        diagnosis = diagnosis.or_else(|| result.and_then(Diagnosis::of));
    }
    item.push_str("</ul>\n");
    if let Some(diagnosis) = diagnosis {
        let notes = cause_notes(
            results, triple, krate, toolchain, verdict, diagnosis, lookup,
        );
        if !notes.is_empty() {
            push!(
                item,
                "<p class=\"cause\"><strong>Likely cause:</strong> {notes}</p>\n"
            );
        }
    }
    item.push_str("</li>\n");
    item
}

/// Plain-language notes on why a cell failed, as escaped HTML: what the
/// first error points to, whether the crate's declared `rust-version`
/// already rules the toolchain out, and whether other targets build.
fn cause_notes(
    results: &ResultsFile,
    triple: &str,
    krate: &PinnedCrate,
    toolchain: &str,
    verdict: Verdict,
    diagnosis: Diagnosis,
    lookup: &Lookup<'_>,
) -> String {
    let mut notes: Vec<String> = Vec::new();
    if let Some(explanation) = diagnosis.cause.explanation() {
        notes.push(escape(explanation));
    }
    if verdict == Verdict::Fails {
        if let Some(declared) = diagnosis.declared_newer {
            notes.push(format!(
                "{name} {version} declares <code>rust-version = \"{declared}\"</code>, newer than \
                 Rust {toolchain_text}, so this failure is expected: use Rust {declared} or newer, \
                 or {older}.",
                name = escape(&krate.name),
                version = escape(&krate.version),
                toolchain_text = escape(toolchain),
                older = older_release_text(krate, toolchain),
            ));
        }
        // A target-specific cause already says why other targets differ.
        if diagnosis.cause != Cause::NoAtomicCas {
            let note = other_targets_note(results, triple, krate, toolchain, lookup);
            if !note.is_empty() {
                notes.push(note);
            }
        }
    }
    notes.join(" ")
}

/// Says whether the crate builds on the other build targets with the same
/// toolchain, which separates target trouble from compiler trouble.
fn other_targets_note(
    results: &ResultsFile,
    triple: &str,
    krate: &PinnedCrate,
    toolchain: &str,
    lookup: &Lookup<'_>,
) -> String {
    let others: Vec<Verdict> = results
        .targets
        .iter()
        .filter(|t| t.as_str() != triple)
        .map(|t| lookup.verdict(&krate.name, t, toolchain))
        .filter(|v| v.is_known())
        .collect();
    let builds = others.iter().filter(|v| v.builds()).count();
    let toolchain = escape(toolchain);
    if others.is_empty() {
        String::new()
    } else if builds == 0 {
        format!("It fails on every other checked target with Rust {toolchain} too.")
    } else {
        format!(
            "With Rust {toolchain} it builds on {builds} of the {} other checked targets, so the \
             failure is specific to some targets.",
            others.len()
        )
    }
}

/// A verdict as the content of a grid cell: symbol for the eye, label for
/// everyone.
fn chip(verdict: Verdict) -> String {
    format!(
        "<span aria-hidden=\"true\">{}</span> {}",
        verdict.symbol(),
        verdict.label()
    )
}

/// The page that lists every crate with, per toolchain, on how many build
/// targets it builds.
fn render_crate_list(results: &ResultsFile, lookup: &Lookup<'_>) -> Result<String, SiteError> {
    let targets = results.targets.len();
    let columns = 3 + results.toolchains.len();
    let mut body = format!(
        "<h1>Crates</h1>\n\
         <p class=\"lead\">The {count} crates checked every week, and on how many of the {targets} \
         build targets each one builds with each compiler. Pick a crate to see every target.</p>\n\
         <div class=\"table-wrap\" role=\"region\" aria-labelledby=\"crate-list-caption\" tabindex=\"0\">\n\
         <table class=\"grid\">\n\
         <caption id=\"crate-list-caption\">Crates and the number of build targets they build on, by toolchain</caption>\n\
         <thead><tr><th scope=\"col\">Crate</th><th scope=\"col\">Version</th>\
         <th scope=\"col\">Declared Rust</th>{headers}</tr></thead>\n",
        count = results.crates.len(),
        headers = toolchain_headers(&results.toolchains, ""),
    );
    let mut group: Option<&str> = None;
    for krate in &results.crates {
        if group != Some(krate.group.as_str()) {
            if group.is_some() {
                body.push_str("</tbody>\n");
            }
            push!(
                body,
                "<tbody>\n<tr><th scope=\"rowgroup\" colspan=\"{columns}\" class=\"group\">{}</th></tr>\n",
                escape(&krate.group)
            );
            group = Some(krate.group.as_str());
        }
        push!(
            body,
            "<tr><th scope=\"row\"><a href=\"{page}\">{name}</a></th><td>{version}</td><td>{declared}</td>",
            page = crate_page_path(&krate.name)?,
            name = escape(&krate.name),
            version = escape(&krate.version),
            declared = declared_text(krate),
        );
        for toolchain in &results.toolchains {
            let verdicts: Vec<Verdict> = results
                .targets
                .iter()
                .map(|t| lookup.verdict(&krate.name, t, toolchain))
                .collect();
            body.push_str(&count_cell(&verdicts, "targets"));
        }
        body.push_str("</tr>\n");
    }
    if group.is_some() {
        body.push_str("</tbody>\n");
    }
    body.push_str("</table>\n</div>\n");
    Ok(layout(
        "Crates | tierwatch",
        &format!(
            "The {} no_std crates tierwatch checks every week, and how many targets and \
             compilers each one builds on.",
            results.crates.len()
        ),
        "",
        results,
        &body,
    ))
}

/// A cell that counts how many of `verdicts` build, coloured by whether all
/// of them do. `noun` names what is counted, such as "targets".
fn count_cell(verdicts: &[Verdict], noun: &str) -> String {
    let total = verdicts.len();
    let builds = verdicts.iter().filter(|v| v.builds()).count();
    let known = verdicts.iter().filter(|v| v.is_known()).count();
    if known == 0 {
        let verdict = if verdicts.iter().all(|v| *v == Verdict::TargetUnavailable) && total > 0 {
            Verdict::TargetUnavailable
        } else if verdicts.iter().all(|v| *v == Verdict::NotRun) {
            Verdict::NotRun
        } else {
            Verdict::Inconclusive
        };
        return format!(
            r#"<td class="{}">{}</td>"#,
            verdict.css_class(),
            verdict.label()
        );
    }
    let class = if builds == total {
        Verdict::Builds.css_class()
    } else if builds == known {
        Verdict::Inconclusive.css_class()
    } else {
        Verdict::Fails.css_class()
    };
    let mut text = format!("{builds} of {total} {noun}");
    if known < total {
        push!(text, ", {} open", total - known);
    }
    format!(r#"<td class="{class}">{text}</td>"#)
}

fn declared_text(krate: &PinnedCrate) -> String {
    krate
        .declared_rust_version
        .as_deref()
        .map_or_else(|| "Not declared".to_owned(), escape)
}

/// "1 target", "11 targets".
fn count_noun(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("{count} {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// "Rust 1.100, 1.96, 1.92 and 1.88", as plain text.
pub(crate) fn toolchain_list(toolchains: &[String]) -> String {
    match toolchains {
        [] => "no compiler".to_owned(),
        [only] => format!("Rust {only}"),
        [first @ .., last] => format!("Rust {} and {last}", first.join(", ")),
    }
}

/// The crate page's summary for search engines and link previews.
fn crate_description(results: &ResultsFile, krate: &PinnedCrate) -> String {
    format!(
        "Does {} {} build on {} with older Rust compilers? Weekly cargo check results for {}.",
        krate.name,
        krate.version,
        count_noun(results.targets.len(), "target"),
        toolchain_list(&results.toolchains),
    )
}

/// The target page's summary for search engines and link previews.
fn target_description(results: &ResultsFile, triple: &str, entry: Option<&CatalogEntry>) -> String {
    let mut text = format!(
        "Which of {} popular no_std crates build on {triple} with {}, why the rest fail, \
         and which release to try instead.",
        results.crates.len(),
        toolchain_list(&results.toolchains),
    );
    if let Some(description) = entry.and_then(|e| e.info.description.as_deref()) {
        text.push_str(" Target: ");
        text.push_str(description);
        text.push('.');
    }
    text
}

/// For each compiler the crate fails with, how long it has failed, as
/// escaped HTML; empty without a history or without failures.
fn failing_history_html(
    results: &ResultsFile,
    krate: &PinnedCrate,
    history: &[RunSummary],
) -> Result<String, SiteError> {
    let mut items = String::new();
    for toolchain in &results.toolchains {
        if let Some(since) = toolchain_page::since_text(history, &krate.name, toolchain) {
            push!(
                items,
                "<li><a href=\"../{page}\">Rust {name}</a>: {since}</li>\n",
                page = toolchain_page_path(toolchain)?,
                name = escape(toolchain),
            );
        }
    }
    if items.is_empty() {
        return Ok(String::new());
    }
    Ok(format!(
        "<h2 id=\"history\">How long it has failed</h2>\n<ul class=\"changes\">\n{items}</ul>\n\
         <p class=\"note\">Counted over the weekly runs on the <a href=\"../{HISTORY_PAGE_PATH}\">history</a> \
         page.</p>\n"
    ))
}

/// The newest release of `krate` that declares support for `toolchain`, as
/// the versions step found it, if it looked.
fn release_for<'a>(krate: &'a PinnedCrate, toolchain: &str) -> Option<&'a ReleaseForToolchain> {
    krate
        .releases_for_older_toolchains
        .iter()
        .find(|r| r.toolchain == toolchain)
}

/// "`lock_api` 0.4.14" or "an older release of `lock_api`", as escaped HTML, to
/// finish "use Rust 1.95 or newer, or ...". Names the release only when the
/// results file says which one declares support for `toolchain`.
fn older_release_text(krate: &PinnedCrate, toolchain: &str) -> String {
    let name = escape(&krate.name);
    match release_for(krate, toolchain) {
        Some(ReleaseForToolchain {
            version: Some(version),
            ..
        }) => format!(
            "{name} {version}, the newest release that declares support for Rust {toolchain} \
             (tierwatch has not checked it)",
            version = escape(version),
            toolchain = escape(toolchain),
        ),
        Some(ReleaseForToolchain { version: None, .. }) => format!(
            "a release of {name} older than any that declares a <code>rust-version</code> \
             (none declares Rust {} or older)",
            escape(toolchain)
        ),
        None => format!("an older release of {name}"),
    }
}

/// The crate page's list of releases that declare support for toolchains
/// the checked release does not, with toolchains that share a release
/// merged: "Rust 1.92 and 1.88: 1.30.0 (declares 1.85)". Escaped HTML, or
/// empty when there is nothing to list.
fn older_releases_html(krate: &PinnedCrate) -> String {
    let mut groups: Vec<(Vec<&str>, &ReleaseForToolchain)> = Vec::new();
    for release in &krate.releases_for_older_toolchains {
        match groups.iter_mut().find(|(_, r)| {
            r.version == release.version && r.declared_rust_version == release.declared_rust_version
        }) {
            Some((toolchains, _)) => toolchains.push(&release.toolchain),
            None => groups.push((vec![&release.toolchain], release)),
        }
    }
    if groups.is_empty() {
        return String::new();
    }
    let name = escape(&krate.name);
    let mut items = String::new();
    for (toolchains, release) in groups {
        let toolchains: Vec<String> = toolchains.iter().map(|t| escape(t)).collect();
        let toolchains = match toolchains.as_slice() {
            [one] => one.clone(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
            [] => continue,
        };
        let release_text = match (&release.version, &release.declared_rust_version) {
            (Some(version), Some(declared)) => format!(
                "<a href=\"https://crates.io/crates/{name}/{v}\">{v}</a> (declares {d})",
                v = escape(version),
                d = escape(declared),
            ),
            (Some(version), None) => format!(
                "<a href=\"https://crates.io/crates/{name}/{v}\">{v}</a> (declares no \
                 <code>rust-version</code>)",
                v = escape(version),
            ),
            (None, _) => "no release declares support".to_owned(),
        };
        push!(items, "<li>Rust {toolchains}: {release_text}</li>\n");
    }
    format!(
        "<h2 id=\"older\">On older compilers</h2>\n\
         <p>{name} {version} declares a <code>rust-version</code> newer than some of the checked \
         compilers. The newest release that declares support for each of them, from the \
         crates.io index:</p>\n<ul class=\"older\">\n{items}</ul>\n\
         <p class=\"note\">tierwatch checks only {name} {version}, so these releases are where \
         a project pinned on an older compiler can look first, not tested results. With \
         <code>incompatible-rust-versions = \"fallback\"</code>, Cargo picks the same release \
         when your version requirement allows it and your package declares that compiler as \
         its <code>rust-version</code>.</p>\n",
        version = escape(&krate.version),
    )
}

/// One crate's page: a target x toolchain grid.
fn render_crate(
    results: &ResultsFile,
    krate: &PinnedCrate,
    lookup: &Lookup<'_>,
    history: &[RunSummary],
) -> Result<String, SiteError> {
    let name = escape(&krate.name);
    let version = escape(&krate.version);
    let mut body = format!(
        "<p class=\"crumbs\"><a href=\"../{CRATES_PAGE_PATH}\">All crates</a></p>\n\
         <h1>{name} {version}</h1>\n\
         <dl class=\"facts\">\n<dt>Group</dt><dd>{group}</dd>\n\
         <dt>Declared Rust</dt><dd>{declared}</dd>\n\
         <dt>Links</dt><dd><a href=\"https://crates.io/crates/{name}/{version}\">crates.io</a>, \
         <a href=\"https://docs.rs/{name}/{version}\">docs.rs</a></dd>\n</dl>\n",
        group = escape(&krate.group),
        declared = declared_text(krate),
    );

    let mut verdicts_by_target = Vec::with_capacity(results.targets.len());
    let mut failing = 0;
    let mut definite = 0;
    for triple in &results.targets {
        let verdicts: Vec<(&str, Verdict)> = results
            .toolchains
            .iter()
            .map(|t| (t.as_str(), lookup.verdict(&krate.name, triple, t)))
            .collect();
        failing += verdicts
            .iter()
            .filter(|(_, v)| *v == Verdict::Fails)
            .count();
        definite += verdicts.iter().filter(|(_, v)| v.is_known()).count();
        verdicts_by_target.push((triple, verdicts));
    }
    if definite == 0 {
        body.push_str("<p>This week's run has no definite result for this crate.</p>\n");
    } else if failing == 0 {
        push!(
            body,
            "<p>Builds on every checked target and toolchain with a definite result \
             ({definite} of {}).</p>\n",
            results.targets.len() * results.toolchains.len()
        );
    } else {
        push!(
            body,
            "<p>Fails on {failing} of the {definite} target and toolchain pairs with a definite \
             result. Pick a failing cell for the compiler error and its likely cause.</p>\n"
        );
    }

    push!(
        body,
        "<h2 id=\"targets\">Targets</h2>\n\
         <div class=\"table-wrap\" role=\"region\" aria-labelledby=\"crate-caption\" tabindex=\"0\">\n\
         <table class=\"grid\">\n\
         <caption id=\"crate-caption\">Build results of {name} {version} by target and toolchain</caption>\n\
         <thead><tr><th scope=\"col\">Target</th>{headers}<th scope=\"col\">Oldest passing</th></tr></thead>\n<tbody>\n",
        headers = toolchain_headers(&results.toolchains, "../"),
    );
    for (triple, verdicts) in &verdicts_by_target {
        let page = target_page_path(triple)?;
        push!(
            body,
            "<tr><th scope=\"row\"><a href=\"../{page}\">{}</a></th>",
            escape(triple)
        );
        for &(toolchain, verdict) in verdicts {
            if matches!(
                verdict,
                Verdict::Builds | Verdict::NotRun | Verdict::TargetUnavailable
            ) {
                push!(
                    body,
                    r#"<td class="{}">{}</td>"#,
                    verdict.css_class(),
                    chip(verdict)
                );
            } else {
                push!(
                    body,
                    r#"<td class="{}"><a href="../{page}#{id}">{}</a></td>"#,
                    verdict.css_class(),
                    chip(verdict),
                    id = escape(&detail_id(&krate.name, toolchain)),
                );
            }
        }
        push!(body, "<td>{}</td></tr>\n", oldest_text(verdicts));
    }
    body.push_str("</tbody>\n</table>\n</div>\n");
    push!(
        body,
        "<p class=\"note\">Each cell combines both resolve modes; \
         <a href=\"../index.html#legend\">how to read the results</a>.</p>\n"
    );
    body.push_str(&failing_history_html(results, krate, history)?);
    body.push_str(&older_releases_html(krate));
    Ok(layout(
        &format!("{} | tierwatch", krate.name),
        &crate_description(results, krate),
        "../",
        results,
        &body,
    ))
}

/// One outcome as escaped HTML, with its detail in a code element.
fn outcome_text(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Pass => "passes".to_owned(),
        Outcome::CompileError { first_error } => {
            format!("compile error: <code>{}</code>", escape(first_error))
        }
        Outcome::ResolveError { message } => {
            format!(
                "no dependency versions fit: <code>{}</code>",
                escape(message)
            )
        }
        Outcome::TargetUnavailable => "no standard library for this target".to_owned(),
        Outcome::Timeout { seconds } => format!("stopped after {seconds} seconds"),
        Outcome::InfraError { message } => {
            format!("runner problem: <code>{}</code>", escape(message))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::TargetInfo;
    use crate::matrix::CheckKey;

    fn compile_error() -> Outcome {
        Outcome::CompileError {
            first_error: "error[E0658]: use of unstable library feature".into(),
        }
    }

    #[test]
    fn verdicts_combine_both_modes() {
        let pass = Outcome::Pass;
        let fail = compile_error();
        let resolve = Outcome::ResolveError {
            message: "failed to select a version".into(),
        };
        let timeout = Outcome::Timeout { seconds: 600 };
        let cases = [
            (Some(&pass), Some(&pass), Verdict::Builds),
            (Some(&fail), Some(&pass), Verdict::BuildsWithFallback),
            (Some(&resolve), Some(&pass), Verdict::BuildsWithFallback),
            (Some(&pass), Some(&fail), Verdict::BuildsNewestOnly),
            (Some(&fail), Some(&resolve), Verdict::Fails),
            (
                Some(&Outcome::TargetUnavailable),
                Some(&pass),
                Verdict::TargetUnavailable,
            ),
            (
                None,
                Some(&Outcome::TargetUnavailable),
                Verdict::TargetUnavailable,
            ),
            (Some(&timeout), Some(&pass), Verdict::Inconclusive),
            (Some(&fail), Some(&timeout), Verdict::Inconclusive),
            (Some(&pass), None, Verdict::Inconclusive),
            (None, None, Verdict::NotRun),
        ];
        for (latest, msrv, expected) in cases {
            assert_eq!(Verdict::of(latest, msrv), expected, "{latest:?} {msrv:?}");
        }
    }

    #[test]
    fn only_build_verdicts_build_and_only_they_and_fails_are_known() {
        let builds: Vec<Verdict> = Verdict::ALL.into_iter().filter(|v| v.builds()).collect();
        assert_eq!(
            builds,
            [
                Verdict::Builds,
                Verdict::BuildsWithFallback,
                Verdict::BuildsNewestOnly
            ]
        );
        let known: Vec<Verdict> = Verdict::ALL.into_iter().filter(|v| v.is_known()).collect();
        assert_eq!(known.len(), 4);
        assert!(known.contains(&Verdict::Fails));
    }

    #[test]
    fn verdict_texts_are_distinct() {
        let labels: std::collections::HashSet<_> = Verdict::ALL.iter().map(|v| v.label()).collect();
        let symbols: std::collections::HashSet<_> =
            Verdict::ALL.iter().map(|v| v.symbol()).collect();
        let classes: std::collections::HashSet<_> =
            Verdict::ALL.iter().map(|v| v.css_class()).collect();
        assert_eq!(labels.len(), Verdict::ALL.len());
        assert_eq!(symbols.len(), Verdict::ALL.len());
        assert_eq!(classes.len(), Verdict::ALL.len());
        for verdict in Verdict::ALL {
            assert!(
                STYLE_SHEET.contains(&format!(".{}", verdict.css_class())),
                "{verdict:?} has no style"
            );
        }
    }

    #[test]
    fn oldest_passing_walks_back_to_the_first_failure() {
        use Verdict::{Builds, BuildsWithFallback, Fails, Inconclusive, NotRun};
        let walk = |v: &[Verdict]| {
            let named: Vec<(&str, Verdict)> = ["1.100", "1.96", "1.92", "1.88"]
                .into_iter()
                .zip(v.iter().copied())
                .collect();
            oldest_passing(&named).map(|(t, _)| t)
        };
        assert_eq!(walk(&[Builds, Builds, Builds, Builds]), Some("1.88"));
        assert_eq!(walk(&[Builds, Builds, Fails, Builds]), Some("1.96"));
        assert_eq!(walk(&[Fails, Builds, Builds, Builds]), None);
        assert_eq!(walk(&[NotRun, Inconclusive, Builds, Fails]), Some("1.92"));
        assert_eq!(walk(&[NotRun, NotRun, NotRun, NotRun]), None);
        assert_eq!(
            oldest_passing(&[("1.100", Builds), ("1.96", BuildsWithFallback)]),
            Some(("1.96", BuildsWithFallback))
        );
    }

    #[test]
    fn escape_covers_html_specials() {
        assert_eq!(
            escape(r#"<a href="x">Tom & 'Jerry'</a>"#),
            "&lt;a href=&quot;x&quot;&gt;Tom &amp; &#39;Jerry&#39;&lt;/a&gt;"
        );
        assert_eq!(escape("thumbv7em-none-eabihf"), "thumbv7em-none-eabihf");
    }

    #[test]
    fn target_pages_stay_in_their_directory() {
        assert_eq!(
            target_page_path("thumbv8m.main-none-eabihf").unwrap(),
            "targets/thumbv8m.main-none-eabihf.html"
        );
        for bad in ["", "../index", ".hidden", "a/b", "Thumb", "x86 64", "a\\b"] {
            assert!(target_page_path(bad).is_err(), "{bad:?}");
        }
    }

    const TARGET: &str = "thumbv6m-none-eabi";
    const METADATA_ONLY: &str = "aarch64-unknown-qnx";

    fn entry(triple: &str, tracked: Tracking, known_by: &[&str]) -> CatalogEntry {
        CatalogEntry {
            info: TargetInfo {
                triple: triple.into(),
                tier: Some(2),
                std: Some(false),
                host_tools: Some(false),
                description: Some("Bare ARMv6-M <test>".into()),
                standard_library_support: None,
            },
            in_pinned_nightly: true,
            known_by: known_by.iter().map(|s| (*s).to_owned()).collect(),
            tracked: Some(tracked),
        }
    }

    fn catalog() -> TargetCatalog {
        TargetCatalog {
            nightly: "nightly-2026-12-09".into(),
            stable_toolchains: vec!["1.100".into(), "1.88".into()],
            targets: vec![
                entry(METADATA_ONLY, Tracking::MetadataOnly, &["1.100"]),
                entry(TARGET, Tracking::Build, &["1.100", "1.88"]),
            ],
        }
    }

    fn probe(krate: &str, toolchain: &str, mode: ResolveMode, outcome: Outcome) -> ProbeResult {
        ProbeResult {
            crate_name: krate.into(),
            crate_version: "1.0.0".into(),
            declared_rust_version: None,
            toolchain: toolchain.into(),
            target: TARGET.into(),
            mode,
            default_features: false,
            outcome,
            duration_ms: 1,
            checked_at: "2026-12-11T00:00:00Z".into(),
        }
    }

    fn results() -> ResultsFile {
        let pinned = |name: &str, group: &str| PinnedCrate {
            name: name.into(),
            version: "1.0.0".into(),
            declared_rust_version: Some("1.90".into()),
            group: group.into(),
            releases_for_older_toolchains: Vec::new(),
        };
        // bytes: fails on 1.88 in both modes. fixed: builds only with the
        // fallback resolver. 1.100 was not run.
        let results = vec![
            probe("bytes", "1.88", ResolveMode::Latest, compile_error()),
            probe("bytes", "1.88", ResolveMode::MsrvAware, compile_error()),
            probe("fixed", "1.88", ResolveMode::Latest, compile_error()),
            probe("fixed", "1.88", ResolveMode::MsrvAware, Outcome::Pass),
        ];
        let missing = ["bytes", "fixed"]
            .into_iter()
            .flat_map(|krate| {
                ResolveMode::ALL.into_iter().map(move |mode| CheckKey {
                    crate_name: krate.into(),
                    toolchain: "1.100".into(),
                    target: TARGET.into(),
                    mode,
                })
            })
            .collect();
        ResultsFile {
            format: 1,
            date: "2026-12-11".into(),
            versions_picked_at: "2026-12-11T16:25:50Z".into(),
            toolchains: vec!["1.100".into(), "1.88".into()],
            targets: vec![TARGET.into()],
            crates: vec![pinned("bytes", "Data"), pinned("fixed", "Numbers & math")],
            expected_checks: 8,
            summary: BTreeMap::from([
                ("compile-error".to_owned(), 3),
                ("pass".to_owned(), 1),
                ("missing".to_owned(), 4),
            ]),
            missing,
            results,
        }
    }

    #[test]
    fn each_page_describes_itself_and_links_the_source() {
        let mut results = results();
        results.crates[0].declared_rust_version = None;
        let pages = render(&results, None, &catalog()).unwrap();

        let target = page(&pages, "targets/thumbv6m-none-eabi.html");
        assert!(target.contains(
            "<meta name=\"description\" content=\"Which of 2 popular no_std crates build on \
             thumbv6m-none-eabi with Rust 1.100 and 1.88, why the rest fail, and which release \
             to try instead. Target: Bare ARMv6-M &lt;test&gt;.\">"
        ));
        let bytes = page(&pages, "crates/bytes.html");
        assert!(bytes.contains(
            "<meta property=\"og:description\" content=\"Does bytes 1.0.0 build on 1 target \
             with older Rust compilers? Weekly cargo check results for Rust 1.100 and 1.88.\">"
        ));
        assert!(bytes.contains("<dt>Declared Rust</dt><dd>Not declared</dd>"));
        let toolchain = page(&pages, "toolchains/1.88.html");
        assert!(toolchain.contains("content=\"Pinned on Rust 1.88? "));
        assert!(toolchain.contains("1.0.0</strong> (declares no Rust version) fails on"));
        assert!(page(&pages, "index.html").contains(&format!(
            "<meta name=\"description\" content=\"{SITE_DESCRIPTION}\">"
        )));

        for page in pages.iter().filter(|p| p.path != STYLE_SHEET_PATH) {
            assert!(
                page.contents.contains(&format!(
                    "<a href=\"{REPOSITORY_URL}/issues/new?template=wrong-result.yml\">"
                )),
                "{} has no link to report a wrong result",
                page.path
            );
        }
    }

    #[test]
    fn the_front_page_explains_how_to_check_a_project() {
        let pages = render(&results(), None, &catalog()).unwrap();
        let index = page(&pages, "index.html");
        assert!(index.contains("<h2 id=\"check\">Check your own project</h2>"));
        assert!(index.contains(
            "<pre><code>cargo install --git https://github.com/romunac/tierwatch --locked \
             tierwatch\ntierwatch lockfile --target thumbv7em-none-eabihf</code></pre>"
        ));
        assert!(
            page(&pages, "crates/bytes.html")
                .contains("<a href=\"../index.html#check\">Check your project</a>")
        );
    }

    #[test]
    fn toolchain_lists_read_as_a_sentence() {
        let list = |items: &[&str]| {
            toolchain_list(&items.iter().map(|&s| s.to_owned()).collect::<Vec<_>>())
        };
        assert_eq!(list(&[]), "no compiler");
        assert_eq!(list(&["1.88"]), "Rust 1.88");
        assert_eq!(list(&["1.96", "1.88"]), "Rust 1.96 and 1.88");
        assert_eq!(
            list(&["1.100", "1.96", "1.88"]),
            "Rust 1.100, 1.96 and 1.88"
        );
    }

    fn page<'a>(pages: &'a [Page], path: &str) -> &'a str {
        &pages
            .iter()
            .find(|p| p.path == path)
            .unwrap_or_else(|| panic!("no page {path}"))
            .contents
    }

    #[test]
    fn site_has_an_index_a_style_sheet_and_a_page_per_build_target() {
        let pages = render(&results(), None, &catalog()).unwrap();
        let paths: Vec<&str> = pages.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "index.html",
                "style.css",
                "targets/thumbv6m-none-eabi.html",
                "toolchains/1.100.html",
                "toolchains/1.88.html",
                "crates.html",
                "crates/bytes.html",
                "crates/fixed.html"
            ]
        );
        for page in pages.iter().filter(|p| p.path != STYLE_SHEET_PATH) {
            assert!(
                page.contents
                    .starts_with("<!DOCTYPE html>\n<html lang=\"en\">")
            );
            assert!(page.contents.ends_with("</html>\n"));
            assert_eq!(page.contents.matches("<h1>").count(), 1, "{}", page.path);
            assert!(!page.contents.contains("<test>"), "unescaped text");
        }
    }

    #[test]
    fn index_summarises_each_target_and_toolchain() {
        let pages = render(&results(), None, &catalog()).unwrap();
        let index = page(&pages, "index.html");
        assert!(
            index.contains(r#"<a href="targets/thumbv6m-none-eabi.html">thumbv6m-none-eabi</a>"#)
        );
        assert!(index.contains("Bare ARMv6-M &lt;test&gt;"));
        // 1.100 was not run; on 1.88 fixed builds and bytes fails.
        assert!(
            index.contains(r#"<td class="v-not-run">Not run</td>"#),
            "{index}"
        );
        assert!(
            index.contains(r#"<td class="v-fallback">1 of 2 build</td>"#),
            "{index}"
        );
        // The metadata-only target is listed, and 1.88 does not know it.
        assert!(index.contains(METADATA_ONLY));
        assert!(index.contains(r#"<td class="v-not-run">Known to rustc</td><td class="v-unavailable">Not in this toolchain</td>"#));
        assert!(index.contains("4 checks have no result this week"));
        assert!(index.contains(r#"href="data/2026-12-11.json""#));
        assert!(index.contains(r#"href="data/targets.json""#));
        assert!(index.contains(r#"href="style.css""#));
        assert!(index.contains(
            r#"The results data is public domain under <a href="https://creativecommons.org/publicdomain/zero/1.0/">CC0 1.0</a>."#
        ));
    }

    #[test]
    fn target_page_has_a_grouped_crate_grid_and_failure_details() {
        let pages = render(&results(), None, &catalog()).unwrap();
        let target = page(&pages, "targets/thumbv6m-none-eabi.html");
        assert!(target.contains(r#"href="../style.css""#));
        assert!(
            target.contains(
                r#"<th scope="rowgroup" colspan="6" class="group">Numbers &amp; math</th>"#
            )
        );
        assert_eq!(target.matches("<tbody>").count(), 2);
        // Cells that are not plain builds link to their details.
        assert!(target.contains(
            r##"<td class="v-fails"><a href="#detail-bytes-1.88"><span aria-hidden="true">✗</span> Fails</a></td>"##
        ));
        assert!(target.contains(r#"<li id="detail-bytes-1.88">"#));
        assert!(target.contains(
            "Newest dependencies: compile error: <code>error[E0658]: use of unstable library feature</code>"
        ));
        assert!(target.contains(r#"<li id="detail-fixed-1.88">"#));
        assert!(target.contains("MSRV-aware resolver: passes"));
        // Oldest passing: bytes never builds, fixed builds on 1.88 with the
        // fallback resolver.
        assert!(target.contains("<td>None</td></tr>"));
        assert!(target.contains("<td>Rust 1.88 (MSRV-aware)</td></tr>"));
        assert!(target.contains("Off (<code>default-features = false</code>)"));
        assert!(target.contains("Rust 1.100, Rust 1.88"));
    }

    #[test]
    fn failure_details_name_the_likely_cause() {
        let mut results = results();
        for result in &mut results.results {
            result.declared_rust_version = Some("1.90".into());
        }
        let pages = render(&results, None, &catalog()).unwrap();
        let target = page(&pages, "targets/thumbv6m-none-eabi.html");
        // bytes fails in both modes on 1.88 and declares 1.90.
        let bytes = target
            .split(r#"<li id="detail-bytes-1.88">"#)
            .nth(1)
            .unwrap()
            .split("</li>\n<li id=")
            .next()
            .unwrap();
        assert!(
            bytes.contains("<p class=\"cause\"><strong>Likely cause:</strong> The code uses a language or library feature that this compiler has not stabilised yet"),
            "{bytes}"
        );
        assert!(bytes.contains(
            "bytes 1.0.0 declares <code>rust-version = \"1.90\"</code>, newer than Rust 1.88, \
             so this failure is expected"
        ));
        // With one build target there is nothing to compare against.
        assert!(!bytes.contains("other checked targets"));
        // fixed builds with the fallback resolver, so its failure is not
        // "expected": only the cause of the newest-dependencies error shows.
        let fixed = target
            .split(r#"<li id="detail-fixed-1.88">"#)
            .nth(1)
            .unwrap();
        assert!(fixed.contains("Likely cause:"));
        assert!(!fixed.contains("so this failure is expected"));
    }

    fn with_older_releases(mut results: ResultsFile) -> ResultsFile {
        let bytes = &mut results.crates[0];
        bytes.releases_for_older_toolchains = vec![ReleaseForToolchain {
            toolchain: "1.88".into(),
            version: Some("0.9.2".into()),
            declared_rust_version: Some("1.85".into()),
        }];
        for result in &mut results.results {
            result.declared_rust_version = Some("1.90".into());
        }
        results
    }

    #[test]
    fn expected_failures_name_the_release_that_declares_the_toolchain() {
        let pages = render(&with_older_releases(results()), None, &catalog()).unwrap();
        let target = page(&pages, "targets/thumbv6m-none-eabi.html");
        assert!(
            target.contains(
                "use Rust 1.90 or newer, or bytes 0.9.2, the newest release that declares support \
                 for Rust 1.88 (tierwatch has not checked it)."
            ),
            "{target}"
        );
    }

    #[test]
    fn crate_page_lists_releases_for_older_compilers() {
        let mut results = with_older_releases(results());
        results.toolchains.push("1.85".into());
        results.crates[0].releases_for_older_toolchains.extend([
            ReleaseForToolchain {
                toolchain: "1.85".into(),
                version: Some("0.9.2".into()),
                declared_rust_version: Some("1.85".into()),
            },
            ReleaseForToolchain {
                toolchain: "1.78".into(),
                version: None,
                declared_rust_version: None,
            },
        ]);
        let pages = render(&results, None, &catalog()).unwrap();
        let bytes = page(&pages, "crates/bytes.html");
        assert!(
            bytes.contains("<h2 id=\"older\">On older compilers</h2>"),
            "{bytes}"
        );
        assert!(bytes.contains(
            "<li>Rust 1.88 and 1.85: <a href=\"https://crates.io/crates/bytes/0.9.2\">0.9.2</a> \
             (declares 1.85)</li>"
        ));
        assert!(bytes.contains("<li>Rust 1.78: no release declares support</li>"));
        assert!(bytes.contains("tierwatch checks only bytes 1.0.0"));
        // A crate whose checked release supports every compiler has no list.
        assert!(!page(&pages, "crates/fixed.html").contains("On older compilers"));
    }

    #[test]
    fn expected_failures_without_a_known_older_release_stay_general() {
        let mut results = results();
        for result in &mut results.results {
            result.declared_rust_version = Some("1.90".into());
        }
        let pages = render(&results, None, &catalog()).unwrap();
        let target = page(&pages, "targets/thumbv6m-none-eabi.html");
        assert!(target.contains("use Rust 1.90 or newer, or an older release of bytes."));
    }

    #[test]
    fn failure_details_compare_with_the_other_targets() {
        let mut results = results();
        let other = "thumbv7em-none-eabihf";
        results.targets.push(other.into());
        for mode in ResolveMode::ALL {
            let mut pass = probe("bytes", "1.88", mode, Outcome::Pass);
            pass.target = other.into();
            results.results.push(pass);
        }
        let pages = render(&results, None, &catalog()).unwrap();
        let target = page(&pages, "targets/thumbv6m-none-eabi.html");
        assert!(
            target.contains(
                "With Rust 1.88 it builds on 1 of the 1 other checked targets, so the failure is \
                 specific to some targets."
            ),
            "{target}"
        );
    }

    #[test]
    fn crate_list_counts_targets_per_toolchain() {
        let pages = render(&results(), None, &catalog()).unwrap();
        let list = page(&pages, CRATES_PAGE_PATH);
        assert!(list.contains(r#"<a href="crates/bytes.html">bytes</a>"#));
        assert!(
            list.contains(
                r#"<th scope="rowgroup" colspan="5" class="group">Numbers &amp; math</th>"#
            )
        );
        // 1.100 was not run; on 1.88 bytes fails and fixed builds.
        assert!(
            list.contains(
                r#"<td class="v-not-run">Not run</td><td class="v-fails">0 of 1 targets</td>"#
            ),
            "{list}"
        );
        assert!(list.contains(r#"<td class="v-builds">1 of 1 targets</td>"#));
        // Every page links to the list.
        assert!(page(&pages, "index.html").contains(r#"<a href="crates.html">Crates</a>"#));
    }

    #[test]
    fn crate_page_has_a_target_by_toolchain_grid() {
        let pages = render(&results(), None, &catalog()).unwrap();
        let bytes = page(&pages, "crates/bytes.html");
        assert!(bytes.contains("<h1>bytes 1.0.0</h1>"));
        assert!(bytes.contains(r#"<a href="../crates.html">All crates</a>"#));
        assert!(bytes.contains(r#"<a href="https://docs.rs/bytes/1.0.0">docs.rs</a>"#));
        assert!(bytes.contains("Fails on 1 of the 1 target and toolchain pairs"));
        // Failing cells link to the details on the target page.
        assert!(bytes.contains(
            r#"<td class="v-fails"><a href="../targets/thumbv6m-none-eabi.html#detail-bytes-1.88"><span aria-hidden="true">✗</span> Fails</a></td>"#
        ));
        assert!(bytes.contains("<td>None</td></tr>"));
        let fixed = page(&pages, "crates/fixed.html");
        assert!(fixed.contains(
            "Builds on every checked target and toolchain with a definite result (1 of 2)."
        ));
        assert!(fixed.contains("<td>Rust 1.88 (MSRV-aware)</td></tr>"));
    }

    #[test]
    fn index_lists_changes_since_the_earlier_run() {
        let mut previous = results();
        previous.date = "2026-12-04".into();
        // bytes built on 1.88 last week; fixed was checked at 0.9.
        for result in &mut previous.results {
            if result.crate_name == "bytes" {
                result.outcome = Outcome::Pass;
            }
        }
        previous.crates[1].version = "0.9.0".into();
        let current = results();
        let changes = crate::compare::compare(&previous, &current);
        let pages = render(&current, Some(&changes), &catalog()).unwrap();
        let index = page(&pages, "index.html");
        assert!(index.contains(
            r#"<h2 id="changes">Changes since <time datetime="2026-12-04">2026-12-04</time></h2>"#
        ));
        // One build target, so "all" of them.
        assert!(
            index.contains(
                r#"<h3>Newly failing</h3>
<ul class="changes">
<li><a href="crates/bytes.html">bytes</a> 1.0.0 on Rust 1.88 now fails on all 1 build targets.</li>"#
            ),
            "{index}"
        );
        assert!(!index.contains("Newly building"));
        assert!(index.contains(r#"<li><a href="crates/fixed.html">fixed</a> 0.9.0 → 1.0.0</li>"#));

        let quiet = crate::compare::compare(&current, &current);
        let pages = render(&current, Some(&quiet), &catalog()).unwrap();
        assert!(page(&pages, "index.html").contains("No crate went from building to failing"));
    }

    #[test]
    fn toolchain_page_lists_failures_and_fallback_fixes() {
        let mut results = with_older_releases(results());
        results.crates.push(PinnedCrate {
            name: "heapless".into(),
            version: "0.9.4".into(),
            declared_rust_version: None,
            group: "Data".into(),
            releases_for_older_toolchains: Vec::new(),
        });
        for mode in ResolveMode::ALL {
            results
                .results
                .push(probe("heapless", "1.88", mode, Outcome::Pass));
        }
        let pages = render(&results, None, &catalog()).unwrap();
        let toolchain = page(&pages, "toolchains/1.88.html");
        assert!(toolchain.contains("<h1>Rust 1.88</h1>"));
        assert!(
            toolchain.contains(
                "1 of the 3 crates build on all 1 build targets in both resolve modes.</p>"
            )
        );
        // bytes fails everywhere, with its cause and the release to try.
        assert!(toolchain.contains(
            r#"<a href="../crates/bytes.html">bytes</a> 1.0.0</strong> (declares Rust 1.90) fails on all 1 build targets."#
        ), "{toolchain}");
        assert!(toolchain.contains("<strong>Likely cause:</strong> The code uses"));
        assert!(toolchain.contains("Try bytes 0.9.2, the newest release that declares support"));
        // fixed needs the fallback resolver.
        assert!(toolchain.contains("Crates that need the MSRV-aware resolver"));
        assert!(toolchain.contains(
            r#"<li><a href="../crates/fixed.html">fixed</a> 1.0.0 on all 1 build targets</li>"#
        ));
        assert!(
            toolchain.contains(r#"<td class="v-fallback">2 of 3 build</td>"#),
            "{toolchain}"
        );

        // 1.100 was not run: nothing fails, and the open checks are counted.
        let newest = page(&pages, "toolchains/1.100.html");
        assert!(newest.contains("None: no crate fails with Rust 1.100"));
        assert!(newest.contains("3 crate and target pairs have no definite result"));
        assert!(!newest.contains("MSRV-aware resolver</h2>"));

        // The front page links every toolchain page.
        let index = page(&pages, "index.html");
        assert!(index.contains(
            r#"<li><a href="toolchains/1.88.html">Rust 1.88</a> (released <time datetime="2025-06-26">2025-06-26</time>): 1 of 3 crates build on every build target</li>"#
        ), "{index}");
        // The run of 2026-12-11 is before Rust 1.101, so no newer release.
        assert!(!index.contains("after the newest compiler this run checked"));
        assert!(toolchain.contains(
            r#"Rust 1.88 came out on <time datetime="2025-06-26">2025-06-26</time>, about 18 months before this run."#
        ), "{toolchain}");
        assert!(newest.contains("4 weeks before this run."), "{newest}");
        assert!(index.contains(r#"<a href="index.html#toolchains">Compilers</a>"#));
    }

    #[test]
    fn toolchain_page_names_targets_when_only_some_fail() {
        let mut results = results();
        let other = "thumbv7em-none-eabihf";
        results.targets.push(other.into());
        for mode in ResolveMode::ALL {
            let mut pass = probe("bytes", "1.88", mode, Outcome::Pass);
            pass.target = other.into();
            results.results.push(pass);
        }
        let pages = render(&results, None, &catalog()).unwrap();
        let toolchain = page(&pages, "toolchains/1.88.html");
        assert!(toolchain.contains(
            r#"fails on <a href="../targets/thumbv6m-none-eabi.html#detail-bytes-1.88">thumbv6m-none-eabi</a>."#
        ), "{toolchain}");
    }

    #[test]
    fn index_says_when_a_newer_stable_rust_is_out() {
        let mut results = results();
        assert_eq!(newer_stable_than_checked(&results), None);
        results.date = "2026-12-28".into();
        assert_eq!(
            newer_stable_than_checked(&results),
            Some(RustVersion::new(1, 101, None))
        );
        let pages = render(&results, None, &catalog()).unwrap();
        assert!(page(&pages, "index.html").contains(
            r#"Rust 1.101 came out on <time datetime="2026-12-24">2026-12-24</time>, after the newest compiler this run checked."#
        ));
        // A toolchain that is not a version never claims a newer release.
        results.toolchains.push("beta".into());
        assert_eq!(newer_stable_than_checked(&results), None);
    }

    #[test]
    fn ages_are_rounded_to_weeks_then_months() {
        let mut results = results();
        results.date = "2026-11-12".into();
        assert_eq!(age_at_run(&results, "1.100").as_deref(), Some("0 weeks"));
        results.date = "2026-11-19".into();
        assert_eq!(age_at_run(&results, "1.100").as_deref(), Some("1 week"));
        assert_eq!(age_at_run(&results, "1.101"), None);
        results.date = "2027-01-11".into();
        assert_eq!(
            age_at_run(&results, "1.100").as_deref(),
            Some("about 2 months")
        );
        assert_eq!(age_at_run(&results, "beta"), None);
    }

    #[test]
    fn history_lists_every_run_newest_first() {
        let latest = results();
        let mut older = results();
        older.date = "2026-12-04".into();
        older.expected_checks = 10;
        let runs = [RunSummary::of(&latest), RunSummary::of(&older)];
        let page = render_history(&runs, &latest).unwrap();
        assert_eq!(page.path, "history.html");
        let html = &page.contents;
        assert!(html.contains("<caption id=\"history-caption\">2 weekly runs</caption>"));
        // The newest run links to the front page; older ones have no page.
        assert!(html.contains(
            r#"<tr><th scope="row"><a href="index.html"><time datetime="2026-12-11">2026-12-11</time></a></th><td>1 of 8<br><span class="desc">4 without a result</span></td>"#
        ), "{html}");
        assert!(html.contains(
            r#"<tr><th scope="row"><time datetime="2026-12-04">2026-12-04</time></th><td>1 of 10<br>"#
        ));
        // bytes fails on 1.88; fixed builds with the fallback resolver, so
        // nothing builds everywhere in both modes.
        assert!(html.contains(
            r#"<td>Rust 1.100: 0 of 2<br>Rust 1.88: 0 of 2</td><td><a href="crates/bytes.html">bytes</a></td>"#
        ), "{html}");
        assert!(html.contains(r#"<a href="history.html">History</a>"#));
        assert!(html.contains(r#"<a href="data/history.json">"#));
    }

    #[test]
    fn compiler_pages_say_how_long_a_crate_has_failed() {
        let latest = results();
        let mut older = results();
        older.date = "2026-12-04".into();
        let both = [RunSummary::of(&latest), RunSummary::of(&older)];
        let pages = render_with_history(&latest, None, &catalog(), &both).unwrap();
        let toolchain = page(&pages, "toolchains/1.88.html");
        assert!(toolchain.contains(
            r#"Fails in every run so far, the first of them on <time datetime="2026-12-04">2026-12-04</time>."#
        ), "{toolchain}");
        assert!(pages.iter().any(|p| p.path == "history.html"));

        // bytes built in the older run, so its failure is new.
        let mut built = RunSummary::of(&older);
        for t in &mut built.toolchains {
            t.failing.clear();
        }
        let pages =
            render_with_history(&latest, None, &catalog(), &[both[0].clone(), built]).unwrap();
        assert!(
            page(&pages, "toolchains/1.88.html")
                .contains("New this run: it built in the run before.")
        );

        // The crate page says the same per compiler.
        let crate_page = page(&pages, "crates/bytes.html");
        assert!(crate_page.contains(
            r#"<li><a href="../toolchains/1.88.html">Rust 1.88</a>: New this run: it built in the run before.</li>"#
        ), "{crate_page}");

        // Without a history the page says nothing about it.
        let pages = render(&latest, None, &catalog()).unwrap();
        let without = page(&pages, "toolchains/1.88.html");
        assert!(!without.contains("Fails in every run") && !without.contains("New this run"));
        assert!(!page(&pages, "crates/bytes.html").contains("How long it has failed"));
    }

    #[test]
    fn base_urls_are_plain_https_directories() {
        for good in [
            "https://romunac.github.io/tierwatch/",
            "https://example.org/",
        ] {
            assert!(good.parse::<BaseUrl>().is_ok(), "{good}");
        }
        for bad in [
            "http://example.org/",
            "https://example.org",
            "https:///",
            "https://example.org/?x=1/",
            "https://example.org:8080/",
            "https://example.org/<a>/",
        ] {
            assert!(bad.parse::<BaseUrl>().is_err(), "{bad}");
        }
    }

    #[test]
    fn sitemap_lists_html_pages_under_the_base() {
        let base: BaseUrl = "https://romunac.github.io/tierwatch/".parse().unwrap();
        let map = sitemap(
            &base,
            &["index.html", "style.css", "crates/heapless.html"],
            "2026-12-14",
        );
        assert_eq!(
            map,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n\
             <url><loc>https://romunac.github.io/tierwatch/</loc><lastmod>2026-12-14</lastmod></url>\n\
             <url><loc>https://romunac.github.io/tierwatch/crates/heapless.html</loc><lastmod>2026-12-14</lastmod></url>\n\
             </urlset>\n"
        );
    }

    #[test]
    fn pages_carry_link_preview_tags() {
        let pages = render(&results(), None, &catalog()).unwrap();
        let bytes = page(&pages, "crates/bytes.html");
        assert!(bytes.contains(r#"<meta property="og:title" content="bytes | tierwatch">"#));
        assert!(bytes.contains(r#"<meta name="twitter:card" content="summary">"#));
    }

    #[test]
    fn counts_get_thousands_separators() {
        let cases = [
            (0, "0"),
            (999, "999"),
            (1_000, "1,000"),
            (4_278, "4,278"),
            (123_456, "123,456"),
            (1_234_567, "1,234,567"),
        ];
        for (n, text) in cases {
            assert_eq!(thousands(n), text);
        }
    }

    #[test]
    fn toolchain_columns_link_to_the_compiler_pages() {
        let pages = render(&results(), None, &catalog()).unwrap();
        assert!(
            page(&pages, "index.html")
                .contains(r#"<th scope="col"><a href="toolchains/1.88.html">Rust 1.88</a></th>"#)
        );
        assert!(
            page(&pages, "targets/thumbv6m-none-eabi.html").contains(
                r#"<th scope="col"><a href="../toolchains/1.88.html">Rust 1.88</a></th>"#
            )
        );
    }

    #[test]
    fn target_pages_group_failures_by_cause() {
        let mut results = results();
        let pages = render(&results, None, &catalog()).unwrap();
        let target = page(&pages, "targets/thumbv6m-none-eabi.html");
        assert!(target.contains(
            r##"<li><strong>Uses a feature this compiler has not stabilised:</strong> <a href="#detail-bytes-1.88">bytes</a> (Rust 1.88)</li>"##
        ), "{target}");

        // A declared rust-version that rules the compiler out wins.
        for result in &mut results.results {
            result.declared_rust_version = Some("1.90".into());
        }
        let pages = render(&results, None, &catalog()).unwrap();
        assert!(
            page(&pages, "targets/thumbv6m-none-eabi.html")
                .contains("<strong>Declares a newer Rust than the compiler:</strong>")
        );

        // Nothing fails: a sentence says so.
        results.results.retain(|r| r.crate_name != "bytes");
        let pages = render(&results, None, &catalog()).unwrap();
        assert!(page(&pages, "targets/thumbv6m-none-eabi.html").contains("No crate fails here"));
    }

    #[test]
    fn the_next_run_is_the_following_monday() {
        // 2026-12-14 was a Monday; a run on a Monday is followed by the next.
        assert_eq!(next_monday("2026-12-14").as_deref(), Some("2026-12-21"));
        assert_eq!(next_monday("2026-12-12").as_deref(), Some("2026-12-14"));
        assert_eq!(next_monday("2026-12-20").as_deref(), Some("2026-12-21"));
        assert_eq!(next_monday("1970-01-01").as_deref(), Some("1970-01-05"));
        assert_eq!(next_monday("someday"), None);
        let pages = render(&results(), None, &catalog()).unwrap();
        assert!(
            page(&pages, "index.html").contains(
                r#"the next run is due on <time datetime="2026-12-14">2026-12-14</time>."#
            )
        );
    }

    #[test]
    fn a_bad_toolchain_name_is_refused() {
        let mut results = results();
        results.toolchains.push("../1.88".into());
        assert!(render(&results, None, &catalog()).is_err());
    }

    #[test]
    fn a_bad_crate_name_is_refused() {
        let mut results = results();
        results.crates[0].name = "../evil".into();
        let error = render(&results, None, &catalog()).unwrap_err();
        assert!(error.to_string().contains("crate \"../evil\""), "{error}");
    }

    #[test]
    fn a_bad_target_name_is_refused() {
        let mut results = results();
        results.targets = vec!["../evil".into()];
        let error = render(&results, None, &catalog()).unwrap_err();
        assert!(error.to_string().contains("../evil"));
    }
}
