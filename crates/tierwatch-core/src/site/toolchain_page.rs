//! One page per toolchain: what a project pinned on that compiler needs to
//! know, on one page.
//!
//! The target and crate pages answer "what about this target" and "what
//! about this crate". A team that pinned Rust 1.88 asks a third question:
//! which of these crates can I use, on which of my targets, and what do I do
//! about the ones I cannot.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::{
    Lookup, SiteError, Verdict, age_at_run, build_summary_cell, crate_page_path, detail_id, escape,
    layout, older_release_text, release_date, release_for, target_page_path,
};
use crate::ResolveMode;
use crate::catalog::CatalogEntry;
use crate::diagnose::Diagnosis;
use crate::history::{RunSummary, failing_streak};
use crate::matrix::{PinnedCrate, ResultsFile};

/// Path of a toolchain's page, relative to the site's root.
///
/// # Errors
///
/// Fails on the same names as [`target_page_path`].
pub fn toolchain_page_path(toolchain: &str) -> Result<String, SiteError> {
    super::page_path("toolchain", "toolchains", toolchain)
}

/// What one crate does on one toolchain across the build targets.
struct CrateOnToolchain<'a> {
    krate: &'a PinnedCrate,
    /// Targets where it fails in both modes, in config order.
    failing: Vec<&'a str>,
    /// Targets where it builds only with the MSRV-aware resolver.
    fallback_only: Vec<&'a str>,
    /// Targets with no definite verdict.
    open: usize,
    /// True when it builds in both modes on every build target.
    builds_everywhere: bool,
}

impl<'a> CrateOnToolchain<'a> {
    fn of(
        results: &'a ResultsFile,
        krate: &'a PinnedCrate,
        toolchain: &str,
        lookup: &Lookup<'_>,
    ) -> Self {
        let mut failing = Vec::new();
        let mut fallback_only = Vec::new();
        let mut open = 0;
        let mut builds_everywhere = true;
        for triple in &results.targets {
            let verdict = lookup.verdict(&krate.name, triple, toolchain);
            builds_everywhere &= verdict == Verdict::Builds;
            match verdict {
                Verdict::Fails => failing.push(triple.as_str()),
                Verdict::BuildsWithFallback => fallback_only.push(triple.as_str()),
                Verdict::Inconclusive | Verdict::NotRun => open += 1,
                Verdict::Builds | Verdict::BuildsNewestOnly | Verdict::TargetUnavailable => {}
            }
        }
        CrateOnToolchain {
            krate,
            failing,
            fallback_only,
            open,
            builds_everywhere,
        }
    }
}

/// Renders the page of one toolchain.
pub(super) fn render_toolchain(
    results: &ResultsFile,
    toolchain: &str,
    entries: &HashMap<&str, &CatalogEntry>,
    lookup: &Lookup<'_>,
    history: &[RunSummary],
) -> Result<String, SiteError> {
    let name = escape(toolchain);
    let crates: Vec<CrateOnToolchain<'_>> = results
        .crates
        .iter()
        .map(|krate| CrateOnToolchain::of(results, krate, toolchain, lookup))
        .collect();
    let fully = crates.iter().filter(|c| c.builds_everywhere).count();

    let mut body = format!(
        "<p class=\"crumbs\"><a href=\"../index.html#toolchains\">All compilers</a></p>\n\
         <h1>Rust {name}</h1>\n\
         <p class=\"lead\">For projects pinned on Rust {name}: which of the {count} crates build \
         on each target, and what to try for the ones that do not.</p>\n\
         <p>{released}{fully} of the {count} crates build on all {targets} build targets in both resolve \
         modes.</p>\n",
        count = results.crates.len(),
        targets = results.targets.len(),
        released = released_text(results, toolchain),
    );

    push!(
        body,
        "<h2 id=\"targets\">Targets</h2>\n\
         <div class=\"table-wrap\" role=\"region\" aria-labelledby=\"toolchain-caption\" tabindex=\"0\">\n\
         <table class=\"grid\">\n\
         <caption id=\"toolchain-caption\">Crates that build with Rust {name}, by target</caption>\n\
         <thead><tr><th scope=\"col\">Target</th><th scope=\"col\">Crates that build</th></tr></thead>\n<tbody>\n"
    );
    for triple in &results.targets {
        push!(
            body,
            "<tr><th scope=\"row\"><a href=\"../{page}\">{triple}</a></th>{cell}</tr>\n",
            page = target_page_path(triple)?,
            triple = escape(triple),
            cell = build_summary_cell(
                results,
                lookup,
                entries.get(triple.as_str()).copied(),
                triple,
                toolchain
            ),
        );
    }
    body.push_str("</tbody>\n</table>\n</div>\n");

    body.push_str("<h2 id=\"failing\">Crates that fail</h2>\n");
    let failing: Vec<&CrateOnToolchain<'_>> =
        crates.iter().filter(|c| !c.failing.is_empty()).collect();
    if failing.is_empty() {
        push!(
            body,
            "<p>None: no crate fails with Rust {name} on any build target with a definite \
             result.</p>\n"
        );
    } else {
        body.push_str("<ul class=\"details\">\n");
        for krate in failing {
            body.push_str(&failing_item(results, krate, toolchain, lookup, history)?);
        }
        body.push_str("</ul>\n");
    }

    let fallback: Vec<&CrateOnToolchain<'_>> = crates
        .iter()
        .filter(|c| !c.fallback_only.is_empty())
        .collect();
    if !fallback.is_empty() {
        push!(
            body,
            "<h2 id=\"fallback\">Crates that need the MSRV-aware resolver</h2>\n\
             <p>These fail with the newest dependency versions but build with Rust {name} once \
             Cargo picks dependency versions that declare support for it. Cargo does that by \
             default with <code>resolver = \"3\"</code>, the default in the 2024 edition; \
             otherwise set it in <code>.cargo/config.toml</code>:</p>\n\
             <pre><code>[resolver]\nincompatible-rust-versions = \"fallback\"</code></pre>\n\
             <ul class=\"changes\">\n"
        );
        for krate in fallback {
            push!(
                body,
                "<li><a href=\"../{page}\">{crate_name}</a> {version} on {targets}</li>\n",
                page = crate_page_path(&krate.krate.name)?,
                crate_name = escape(&krate.krate.name),
                version = escape(&krate.krate.version),
                targets =
                    targets_text(results, &krate.krate.name, &krate.fallback_only, toolchain)?,
            );
        }
        body.push_str("</ul>\n");
    }

    body.push_str(&open_note(crates.iter().map(|c| c.open).sum(), &name));

    Ok(layout(
        &format!("Rust {toolchain} | tierwatch"),
        &toolchain_description(toolchain),
        "../",
        results,
        &body,
    ))
}

/// "Rust 1.88 came out on 2025-06-26, about 18 months before this run. ",
/// or nothing when the dates are unknown.
fn released_text(results: &ResultsFile, toolchain: &str) -> String {
    let Some(date) = release_date(toolchain) else {
        return String::new();
    };
    let age = age_at_run(results, toolchain)
        .map_or_else(String::new, |age| format!(", {age} before this run"));
    format!(
        "Rust {name} came out on <time datetime=\"{date}\">{date}</time>{age}. ",
        name = escape(toolchain)
    )
}

/// One failing crate: where it fails, why, and what to try.
fn failing_item(
    results: &ResultsFile,
    krate: &CrateOnToolchain<'_>,
    toolchain: &str,
    lookup: &Lookup<'_>,
    history: &[RunSummary],
) -> Result<String, SiteError> {
    let pinned = krate.krate;
    let declared = pinned.declared_rust_version.as_deref().map_or_else(
        || "declares no Rust version".to_owned(),
        |v| format!("declares Rust {}", escape(v)),
    );
    let mut item = format!(
        "<li><p><strong><a href=\"../{page}\">{name}</a> {version}</strong> \
         ({declared}) fails on {targets}.</p>\n",
        page = crate_page_path(&pinned.name)?,
        name = escape(&pinned.name),
        version = escape(&pinned.version),
        targets = targets_text(results, &pinned.name, &krate.failing, toolchain)?,
    );
    // The first failing target's diagnosis speaks for the crate; the target
    // pages hold every error.
    let diagnosis = krate.failing.first().and_then(|triple| {
        ResolveMode::ALL.into_iter().find_map(|mode| {
            lookup
                .get(&pinned.name, triple, toolchain, mode)
                .and_then(Diagnosis::of)
        })
    });
    let mut notes = Vec::new();
    if let Some(diagnosis) = diagnosis {
        if let Some(explanation) = diagnosis.cause.explanation() {
            notes.push(format!(
                "<strong>Likely cause:</strong> {}",
                escape(explanation)
            ));
        }
        if diagnosis.declared_newer.is_some() {
            notes.push(format!(
                "Its declared <code>rust-version</code> rules Rust {} out, so this is expected. \
                 Try {}.",
                escape(toolchain),
                older_release_text(pinned, toolchain),
            ));
        }
    }
    if notes.is_empty() && release_for(pinned, toolchain).is_some() {
        notes.push(format!("Try {}.", older_release_text(pinned, toolchain)));
    }
    if !notes.is_empty() {
        push!(item, "<p class=\"cause\">{}</p>\n", notes.join(" "));
    }
    if let Some(since) = since_text(history, &pinned.name, toolchain) {
        push!(item, "<p class=\"note\">{since}</p>\n");
    }
    item.push_str("</li>\n");
    Ok(item)
}

/// How long the crate has failed with this toolchain, from the history,
/// as escaped HTML. `None` without a history that includes this run.
pub(super) fn since_text(history: &[RunSummary], krate: &str, toolchain: &str) -> Option<String> {
    let (since, runs) = failing_streak(history, krate, toolchain)?;
    let since = escape(since);
    let date = format!("<time datetime=\"{since}\">{since}</time>");
    Some(if runs == 1 && history.len() > 1 {
        "New this run: it built in the run before.".to_owned()
    } else if runs == history.len() {
        format!("Fails in every run so far, the first of them on {date}.")
    } else {
        format!("Fails in every run since {date} ({runs} runs).")
    })
}

/// "all 11 build targets", or the targets as links to the crate's details
/// on each target page.
fn targets_text(
    results: &ResultsFile,
    krate: &str,
    targets: &[&str],
    toolchain: &str,
) -> Result<String, SiteError> {
    if targets.len() == results.targets.len() {
        return Ok(format!("all {} build targets", targets.len()));
    }
    let mut links = Vec::with_capacity(targets.len());
    for triple in targets {
        links.push(format!(
            "<a href=\"../{page}#{id}\">{triple}</a>",
            page = target_page_path(triple)?,
            id = escape(&detail_id(krate, toolchain)),
            triple = escape(triple),
        ));
    }
    Ok(links.join(", "))
}

/// The compiler page's summary for search engines and link previews.
fn toolchain_description(toolchain: &str) -> String {
    format!(
        "Pinned on Rust {toolchain}? Which popular no_std crates fail with it, on which \
         targets, why, and which release to try instead."
    )
}

/// A note on the crate and target pairs with no definite result, as HTML;
/// empty when there are none. `name` is the escaped toolchain.
fn open_note(open: usize, name: &str) -> String {
    if open == 0 {
        return String::new();
    }
    format!(
        "<p class=\"note\">{open} crate and target pairs have no definite result with Rust \
         {name} this week; they are left out above.</p>\n"
    )
}
