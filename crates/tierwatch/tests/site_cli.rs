//! Runs `tierwatch site` on a small results file and the saved target
//! catalog in `tests/fixtures/targets.json`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tierwatch_core::matrix::{PinnedCrate, ResultsFile};
use tierwatch_core::{Outcome, ProbeResult, ResolveMode};

const BUILD_TARGETS: [&str; 11] = [
    "thumbv6m-none-eabi",
    "thumbv7m-none-eabi",
    "thumbv7em-none-eabihf",
    "thumbv8m.main-none-eabihf",
    "riscv32imc-unknown-none-elf",
    "riscv32imac-unknown-none-elf",
    "armv7r-none-eabihf",
    "aarch64-unknown-none",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "armv7-unknown-linux-gnueabihf",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn scratch_dir(test_name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tierwatch-{test_name}-{}", std::process::id()));
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn tierwatch(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tierwatch"))
        .args(args)
        .output()
        .unwrap()
}

/// heapless checked on Rust 1.88 only: it passes everywhere except
/// thumbv6m, where the newest dependencies fail and the MSRV-aware resolver
/// passes.
fn results() -> ResultsFile {
    let mut results = Vec::new();
    for target in BUILD_TARGETS {
        for mode in ResolveMode::ALL {
            let outcome = if target == "thumbv6m-none-eabi" && mode == ResolveMode::Latest {
                Outcome::CompileError {
                    first_error: "error[E0599]: no method named `compare_exchange`".into(),
                }
            } else {
                Outcome::Pass
            };
            results.push(ProbeResult {
                crate_name: "heapless".into(),
                crate_version: "0.9.4".into(),
                declared_rust_version: Some("1.87".into()),
                toolchain: "1.88".into(),
                target: target.into(),
                mode,
                default_features: !target.contains("-none"),
                outcome,
                duration_ms: 1_000,
                checked_at: "2026-12-11T16:30:00Z".into(),
            });
        }
    }
    ResultsFile {
        format: 1,
        date: "2026-12-11".into(),
        versions_picked_at: "2026-12-11T16:25:50Z".into(),
        toolchains: vec!["1.100".into(), "1.96".into(), "1.92".into(), "1.88".into()],
        targets: BUILD_TARGETS.iter().map(|t| (*t).to_owned()).collect(),
        crates: vec![PinnedCrate {
            name: "heapless".into(),
            version: "0.9.4".into(),
            declared_rust_version: Some("1.87".into()),
            group: "Collections".into(),
            releases_for_older_toolchains: Vec::new(),
        }],
        expected_checks: 88,
        summary: BTreeMap::from([
            ("compile-error".to_owned(), 1),
            ("missing".to_owned(), 66),
            ("pass".to_owned(), 21),
        ]),
        // The site does not read `missing`; the count in the summary is
        // enough for this test.
        missing: Vec::new(),
        results,
    }
}

#[test]
fn site_renders_every_page_and_copies_the_data() {
    let dir = scratch_dir("site");
    let results_dir = dir.join("results");
    fs::create_dir_all(&results_dir).unwrap();
    let json = serde_json::to_string(&results()).unwrap();
    fs::write(results_dir.join("2026-12-11.json"), &json).unwrap();
    // An older run in the same directory is the one to compare with: it
    // checked heapless 0.9.3, which failed on x86_64 Linux in both modes.
    let mut older = results();
    older.date = "2026-12-04".into();
    older.crates[0].version = "0.9.3".into();
    for result in &mut older.results {
        result.crate_version = "0.9.3".into();
        if result.target == "x86_64-unknown-linux-gnu" {
            result.outcome = Outcome::CompileError {
                first_error: "error[E0658]: use of unstable library feature".into(),
            };
        }
    }
    // A run older still is not used.
    fs::write(results_dir.join("2026-11-27.json"), "not json").unwrap();
    fs::write(
        results_dir.join("2026-12-04.json"),
        serde_json::to_string(&older).unwrap(),
    )
    .unwrap();

    let targets = repo_root().join("tests/fixtures/targets.json");
    let out = dir.join("site");
    let output = tierwatch(&[
        "site",
        "--results",
        results_dir.to_str().unwrap(),
        "--targets",
        targets.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        format!(
            "wrote 20 pages for the run of 2026-12-11 to {}; \
             since 2026-12-04: 0 newly failing, 1 newly building",
            out.display()
        )
    );

    let index = fs::read_to_string(out.join("index.html")).unwrap();
    assert!(index.contains("Run of <time datetime=\"2026-12-11\">"));
    // Tier and description come from the catalog.
    assert!(index.contains("Bare ARMv6-M"), "{index}");
    // The QNX targets are listed for their metadata only.
    assert!(index.contains("aarch64-unknown-qnx"));
    assert!(index.contains(r#"<td class="v-builds">1 of 1 build</td>"#));
    assert!(index.contains("Changes since <time datetime=\"2026-12-04\">"));
    assert!(
        index.contains(
            r#"<li><a href="crates/heapless.html">heapless</a> 0.9.4 on Rust 1.88 now builds on <a href="targets/x86_64-unknown-linux-gnu.html">x86_64-unknown-linux-gnu</a> (last run checked 0.9.3).</li>"#
        ),
        "{index}"
    );
    assert!(index.contains("heapless</a> 0.9.3 → 0.9.4"));

    for target in BUILD_TARGETS {
        assert!(
            out.join(format!("targets/{target}.html")).is_file(),
            "{target}"
        );
    }
    let thumbv6m = fs::read_to_string(out.join("targets/thumbv6m-none-eabi.html")).unwrap();
    assert!(thumbv6m.contains("Builds with MSRV-aware resolver"));
    assert!(thumbv6m.contains("no method named `compare_exchange`"));
    assert!(thumbv6m.contains("<td>Rust 1.88 (MSRV-aware)</td>"));
    assert!(thumbv6m.contains(r#"<a href="../crates/heapless.html">heapless</a>"#));
    let crate_list = fs::read_to_string(out.join("crates.html")).unwrap();
    assert!(crate_list.contains(r#"<a href="crates/heapless.html">heapless</a>"#));
    let heapless = fs::read_to_string(out.join("crates/heapless.html")).unwrap();
    assert!(heapless.contains(r#"<a href="../targets/thumbv6m-none-eabi.html">"#));
    assert!(heapless.contains(r#"href="../style.css""#));
    let linux = fs::read_to_string(out.join("targets/x86_64-unknown-linux-gnu.html")).unwrap();
    assert!(linux.contains("<dd>On</dd>"));
    assert!(linux.contains("None: every checked crate builds in both modes."));

    // latest.json is a copy at an address that does not change weekly.
    for copy in ["data/2026-12-11.json", "data/latest.json"] {
        assert_eq!(fs::read_to_string(out.join(copy)).unwrap(), json);
    }
    assert_eq!(
        fs::read(out.join("data/targets.json")).unwrap(),
        fs::read(&targets).unwrap()
    );
    assert!(out.join("style.css").is_file());

    // A second run into the same directory is refused, not mixed in.
    let again = tierwatch(&[
        "site",
        "--results",
        results_dir.to_str().unwrap(),
        "--targets",
        targets.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    assert_eq!(again.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&again.stderr).contains("is not empty"));

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn site_reports_a_missing_catalog() {
    let dir = scratch_dir("site-missing");
    let file = dir.join("2026-12-11.json");
    fs::write(&file, serde_json::to_string(&results()).unwrap()).unwrap();
    let output = tierwatch(&[
        "site",
        "--results",
        file.to_str().unwrap(),
        "--targets",
        dir.join("nope.json").to_str().unwrap(),
        "--out",
        dir.join("site").to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("nope.json"));
    assert!(!dir.join("site").exists());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn site_warns_but_publishes_when_the_earlier_run_cannot_be_compared() {
    let dir = scratch_dir("site-bad-previous");
    let results_dir = dir.join("results");
    fs::create_dir_all(&results_dir).unwrap();
    fs::write(
        results_dir.join("2026-12-11.json"),
        serde_json::to_string(&results()).unwrap(),
    )
    .unwrap();
    let mut older = results();
    older.date = "2026-12-04".into();
    older.format = 2;
    fs::write(
        results_dir.join("2026-12-04.json"),
        serde_json::to_string(&older).unwrap(),
    )
    .unwrap();
    let targets = repo_root().join("tests/fixtures/targets.json");
    let out = dir.join("site");
    let output = tierwatch(&[
        "site",
        "--results",
        results_dir.to_str().unwrap(),
        "--targets",
        targets.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("warning: not listing changes"), "{stderr}");
    assert!(stderr.contains("results format 2"), "{stderr}");
    let index = fs::read_to_string(out.join("index.html")).unwrap();
    assert!(!index.contains("Changes since"));

    // Named with --previous, the same file is an error.
    let output = tierwatch(&[
        "site",
        "--results",
        results_dir.join("2026-12-11.json").to_str().unwrap(),
        "--previous",
        results_dir.join("2026-12-04.json").to_str().unwrap(),
        "--targets",
        targets.to_str().unwrap(),
        "--out",
        dir.join("site-2").to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("results format 2"));
    assert!(!dir.join("site-2").exists());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn site_keeps_a_history_of_every_readable_run() {
    let dir = scratch_dir("site-history");
    let results_dir = dir.join("results");
    fs::create_dir_all(&results_dir).unwrap();
    for date in ["2026-11-27", "2026-12-04", "2026-12-11"] {
        let mut run = results();
        run.date = date.into();
        fs::write(
            results_dir.join(format!("{date}.json")),
            serde_json::to_string(&run).unwrap(),
        )
        .unwrap();
    }
    fs::write(results_dir.join("2026-11-20.json"), "not json").unwrap();
    let out = dir.join("site");
    let output = tierwatch(&[
        "site",
        "--results",
        results_dir.to_str().unwrap(),
        "--targets",
        repo_root()
            .join("tests/fixtures/targets.json")
            .to_str()
            .unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--base-url",
        "https://example.org/tierwatch/",
        "--step-summary",
        dir.join("summary.md").to_str().unwrap(),
    ]);
    assert!(output.status.success());
    let summary = fs::read_to_string(dir.join("summary.md")).unwrap();
    assert!(
        summary.starts_with("## tierwatch run of 2026-12-11\n"),
        "{summary}"
    );
    let sitemap = fs::read_to_string(out.join("sitemap.xml")).unwrap();
    assert!(sitemap.contains("<loc>https://example.org/tierwatch/history.html</loc>"));
    // The unreadable file is left out with a warning.
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("leaving") && stderr.contains("2026-11-20.json"),
        "{stderr}"
    );
    let history: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("data/history.json")).unwrap()).unwrap();
    let dates: Vec<&str> = history
        .as_array()
        .unwrap()
        .iter()
        .map(|run| run["date"].as_str().unwrap())
        .collect();
    assert_eq!(dates, ["2026-12-11", "2026-12-04", "2026-11-27"]);
    let page = fs::read_to_string(out.join("history.html")).unwrap();
    assert!(page.contains("3 weekly runs"), "{page}");
}
