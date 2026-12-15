//! Checks that a rendered site is well formed: every page's tags are
//! balanced, no page repeats an id, and every link inside the site points
//! to a file and, with a `#`, to an id on that page.
//!
//! The pages are built with `format!`, so nothing else would catch a tag
//! left open or a link to a page that is never written. The normal test
//! renders a small site; CI also runs the ignored one on the site rendered
//! from the real results, by setting `TIERWATCH_SITE` to its directory.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use tierwatch_core::matrix::{PinnedCrate, ReleaseForToolchain, ResultsFile};
use tierwatch_core::{Outcome, ProbeResult, ResolveMode};

/// Elements that have no closing tag.
const VOID: [&str; 8] = ["meta", "link", "br", "img", "input", "hr", "wbr", "source"];

/// Every `.html` file under `dir`.
fn pages(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(pages(&path));
        } else if path.extension().is_some_and(|e| e == "html") {
            found.push(path);
        }
    }
    found.sort();
    found
}

/// The tags of a page in order: (closing, lower-case name, attribute text).
fn tags(html: &str) -> Vec<(bool, String, &str)> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('>') else { break };
        let inside = &rest[..end];
        rest = &rest[end + 1..];
        if inside.starts_with('!') {
            continue;
        }
        let (closing, inside) = match inside.strip_prefix('/') {
            Some(name) => (true, name),
            None => (false, inside),
        };
        let name_end = inside
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(inside.len());
        out.push((
            closing,
            inside[..name_end].to_ascii_lowercase(),
            &inside[name_end..],
        ));
    }
    out
}

/// Values of `attribute="..."` in a tag's attribute text.
fn attribute<'a>(attributes: &'a str, attribute: &str) -> Option<&'a str> {
    let key = format!(" {attribute}=\"");
    let start = attributes.find(&key)? + key.len();
    let len = attributes[start..].find('"')?;
    Some(&attributes[start..start + len])
}

/// `base/relative`, with `..` and `.` resolved, without touching the disk.
fn resolve(base: &Path, relative: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for component in base.join(relative).components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Every problem found in the site under `dir`, one sentence each.
fn problems(dir: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    let mut ids: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    let mut links: Vec<(PathBuf, String)> = Vec::new();
    for page in pages(dir) {
        let html = fs::read_to_string(&page).unwrap();
        let name = page.strip_prefix(dir).unwrap().display().to_string();
        let mut stack: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for (closing, tag, attributes) in tags(&html) {
            if VOID.contains(&tag.as_str()) {
                continue;
            }
            if closing {
                if stack.last() != Some(&tag) {
                    problems.push(format!("{name}: </{tag}> closes <{:?}>", stack.last()));
                    break;
                }
                stack.pop();
                continue;
            }
            stack.push(tag);
            if let Some(id) = attribute(attributes, "id") {
                if !seen.insert(id.to_owned()) {
                    problems.push(format!("{name}: id {id:?} is used twice"));
                }
            }
            if let Some(href) = attribute(attributes, "href") {
                links.push((page.clone(), href.to_owned()));
            }
        }
        if !stack.is_empty() {
            problems.push(format!("{name}: {stack:?} never closed"));
        }
        ids.insert(resolve(Path::new("/"), &page.display().to_string()), seen);
    }
    for (page, href) in links {
        if href.starts_with("https://") || href.starts_with("http://") || href.starts_with("data:")
        {
            continue;
        }
        let (path, fragment) = href.split_once('#').unwrap_or((&href, ""));
        let target = if path.is_empty() {
            resolve(Path::new("/"), &page.display().to_string())
        } else {
            resolve(page.parent().unwrap(), path)
        };
        if !target.exists() {
            problems.push(format!("{}: link to missing {href}", page.display()));
        } else if !fragment.is_empty() {
            let key = resolve(Path::new("/"), &target.display().to_string());
            if !ids.get(&key).is_some_and(|ids| ids.contains(fragment)) {
                problems.push(format!("{}: link to missing anchor {href}", page.display()));
            }
        }
    }
    problems
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn the_checker_finds_broken_pages() {
    let dir = std::env::temp_dir().join(format!("tierwatch-site-check-{}", std::process::id()));
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(dir.join("crates")).unwrap();
    fs::write(
        dir.join("index.html"),
        r##"<html><body id="a"><p id="a"><a href="crates/x.html#nope">x</a><a href="#b">b</a></body></html>"##,
    )
    .unwrap();
    fs::write(dir.join("crates/x.html"), "<p>fine</p><br>").unwrap();
    let found = problems(&dir);
    assert!(found.iter().any(|p| p.contains("closes")), "{found:?}");
    assert!(found.iter().any(|p| p.contains("used twice")), "{found:?}");
    assert!(
        found
            .iter()
            .any(|p| p.contains("missing anchor crates/x.html#nope")),
        "{found:?}"
    );
    assert!(
        found.iter().any(|p| p.contains("missing anchor #b")),
        "{found:?}"
    );
    fs::remove_dir_all(&dir).unwrap();
}

/// Two crates on two targets and two toolchains, with every kind of cell:
/// builds, builds with the fallback resolver, fails with a declared
/// rust-version and a release to try, times out, and has no result.
fn results(date: &str) -> ResultsFile {
    let targets = ["thumbv6m-none-eabi", "x86_64-unknown-linux-gnu"];
    let toolchains = ["1.100", "1.88"];
    let mut results = Vec::new();
    for krate in ["heapless", "lock_api"] {
        for target in targets {
            for toolchain in toolchains {
                for mode in ResolveMode::ALL {
                    let outcome = match (krate, target, toolchain, mode) {
                        ("lock_api", _, "1.88", _) => Outcome::CompileError {
                            first_error: "error[E0658]: use of unstable library feature".into(),
                        },
                        ("heapless", "thumbv6m-none-eabi", "1.88", ResolveMode::Latest) => {
                            Outcome::CompileError {
                                first_error: "error[E0599]: no method named `fetch_add` found \
                                              for struct `AtomicUsize`"
                                    .into(),
                            }
                        }
                        ("heapless", "x86_64-unknown-linux-gnu", "1.88", ResolveMode::Latest) => {
                            Outcome::Timeout { seconds: 600 }
                        }
                        (
                            "heapless",
                            "x86_64-unknown-linux-gnu",
                            "1.100",
                            ResolveMode::MsrvAware,
                        ) => {
                            continue;
                        }
                        _ => Outcome::Pass,
                    };
                    results.push(ProbeResult {
                        crate_name: krate.into(),
                        crate_version: "1.0.0".into(),
                        declared_rust_version: Some("1.95".into()),
                        toolchain: toolchain.into(),
                        target: target.into(),
                        mode,
                        default_features: target.contains("-none"),
                        outcome,
                        duration_ms: 1,
                        checked_at: format!("{date}T05:00:00Z"),
                    });
                }
            }
        }
    }
    let pinned = |name: &str, older: Vec<ReleaseForToolchain>| PinnedCrate {
        name: name.into(),
        version: "1.0.0".into(),
        declared_rust_version: Some("1.95".into()),
        group: "Group & co".into(),
        releases_for_older_toolchains: older,
    };
    ResultsFile {
        format: 1,
        date: date.into(),
        versions_picked_at: format!("{date}T04:20:00Z"),
        toolchains: toolchains.map(Into::into).to_vec(),
        targets: targets.map(Into::into).to_vec(),
        crates: vec![
            pinned("heapless", Vec::new()),
            pinned(
                "lock_api",
                vec![ReleaseForToolchain {
                    toolchain: "1.88".into(),
                    version: Some("0.4.14".into()),
                    declared_rust_version: Some("1.71.0".into()),
                }],
            ),
        ],
        expected_checks: 16,
        summary: BTreeMap::from([("pass".to_owned(), 10)]),
        missing: Vec::new(),
        results,
    }
}

#[test]
fn a_rendered_site_is_well_formed() {
    let dir = std::env::temp_dir().join(format!("tierwatch-site-wf-{}", std::process::id()));
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    let results_dir = dir.join("results");
    fs::create_dir_all(&results_dir).unwrap();
    for date in ["2026-12-07", "2026-12-14"] {
        fs::write(
            results_dir.join(format!("{date}.json")),
            serde_json::to_string(&results(date)).unwrap(),
        )
        .unwrap();
    }
    let out = dir.join("site");
    let output = Command::new(env!("CARGO_BIN_EXE_tierwatch"))
        .args(["site", "--results"])
        .arg(&results_dir)
        .arg("--targets")
        .arg(repo_root().join("tests/fixtures/targets.json"))
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(out.join("toolchains/1.88.html").is_file());
    let found = problems(&out);
    assert!(found.is_empty(), "{found:#?}");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
#[ignore = "needs TIERWATCH_SITE, a site rendered from the real results"]
fn the_real_site_is_well_formed() {
    let dir = std::env::var_os("TIERWATCH_SITE").expect("set TIERWATCH_SITE to a site directory");
    let found = problems(Path::new(&dir));
    assert!(found.is_empty(), "{found:#?}");
}
