//! Runs the weekly steps, `tierwatch versions`, `matrix` and `merge`, as the
//! workflow does.
//!
//! The default tests need no network and no extra toolchain: they read the
//! saved index file in `tests/fixtures/index` and write job files by hand.
//! The ignored test runs a real job; run it with
//! `cargo test -p tierwatch --test matrix_cli -- --ignored` after
//! `rustup toolchain install 1.88 --profile minimal`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tierwatch_core::matrix::{CheckKey, JobFile, PinnedCrate, ResultsFile, VersionsFile};
use tierwatch_core::{Outcome, ProbeResult, ResolveMode};

const TOOLCHAINS: [&str; 4] = ["1.100", "1.96", "1.92", "1.88"];
const BUILD_TARGETS: usize = 11;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A fresh, empty directory for one test's files.
fn scratch_dir(test_name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tierwatch-{test_name}-{}", std::process::id()));
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A config directory with the shipped toolchains and targets and a crate
/// list with heapless only, the crate the saved index has.
fn heapless_config(dir: &Path) -> PathBuf {
    let config = dir.join("config");
    fs::create_dir_all(&config).unwrap();
    for file in ["toolchains.toml", "targets.toml"] {
        fs::copy(repo_root().join("config").join(file), config.join(file)).unwrap();
    }
    fs::write(
        config.join("crates.toml"),
        "[[crate]]\nname = \"heapless\"\ngroup = \"Collections\"\n",
    )
    .unwrap();
    config
}

fn tierwatch(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tierwatch"))
        .args(args)
        .output()
        .unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn path(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// `tierwatch versions` on the saved index, returning the versions file.
fn pin_heapless(dir: &Path, config: &Path) -> PathBuf {
    let versions = dir.join("versions.json");
    let index_dir = repo_root().join("tests/fixtures/index");
    let output = tierwatch(&[
        "versions",
        "--config",
        path(config),
        "--out",
        path(&versions),
        "--index-dir",
        path(&index_dir),
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    versions
}

fn heapless_result(toolchain: &str, target: &str, mode: ResolveMode) -> ProbeResult {
    ProbeResult {
        crate_name: "heapless".into(),
        crate_version: "0.9.4".into(),
        declared_rust_version: Some("1.88".into()),
        toolchain: toolchain.into(),
        target: target.into(),
        mode,
        default_features: false,
        outcome: Outcome::Pass,
        duration_ms: 800,
        checked_at: "2026-12-11T12:00:00Z".into(),
    }
}

fn write_job(dir: &Path, name: &str, toolchain: &str, results: Vec<ProbeResult>) {
    let job = JobFile {
        toolchain: toolchain.into(),
        targets: vec!["thumbv7em-none-eabihf".into()],
        started_at: "2026-12-11T12:00:00Z".into(),
        finished_at: Some("2026-12-11T12:01:00Z".into()),
        results,
    };
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join(name), serde_json::to_string(&job).unwrap()).unwrap();
}

#[test]
fn versions_pins_the_newest_release() {
    let dir = scratch_dir("versions-pins");
    let config = heapless_config(&dir);
    let versions = pin_heapless(&dir, &config);
    let file: VersionsFile = serde_json::from_str(&fs::read_to_string(versions).unwrap()).unwrap();
    assert_eq!(
        file.crates,
        [PinnedCrate {
            name: "heapless".into(),
            version: "0.9.4".into(),
            declared_rust_version: Some("1.88".into()),
            group: "Collections".into(),
            releases_for_older_toolchains: Vec::new(),
        }]
    );
    assert!(file.picked_at.ends_with('Z'), "{}", file.picked_at);
}

#[test]
fn merge_writes_one_dated_file_and_lists_what_is_missing() {
    let dir = scratch_dir("merge-dated");
    let config = heapless_config(&dir);
    let versions = pin_heapless(&dir, &config);
    let jobs = dir.join("jobs");
    write_job(
        &jobs,
        "job-1.88.json",
        "1.88",
        vec![
            heapless_result("1.88", "thumbv7em-none-eabihf", ResolveMode::MsrvAware),
            heapless_result("1.88", "thumbv7em-none-eabihf", ResolveMode::Latest),
        ],
    );
    fs::write(jobs.join("notes.txt"), "not a job file").unwrap();
    let out_dir = dir.join("results");

    let output = tierwatch(&[
        "merge",
        "--config",
        path(&config),
        "--versions",
        path(&versions),
        "--jobs",
        path(&jobs),
        "--date",
        "2026-12-11",
        "--out-dir",
        path(&out_dir),
    ]);
    assert!(output.status.success(), "{}", stderr(&output));

    let names: Vec<_> = fs::read_dir(&out_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["2026-12-11.json"]);
    let text = fs::read_to_string(out_dir.join("2026-12-11.json")).unwrap();
    assert_eq!(text.lines().count(), 1, "the file is compact");
    let results: ResultsFile = serde_json::from_str(&text).unwrap();

    let expected = TOOLCHAINS.len() * BUILD_TARGETS * ResolveMode::ALL.len();
    assert_eq!(results.date, "2026-12-11");
    assert_eq!(results.toolchains, TOOLCHAINS);
    assert_eq!(results.targets.len(), BUILD_TARGETS);
    assert_eq!(results.expected_checks, expected);
    assert_eq!(results.summary["pass"], 2);
    assert_eq!(results.summary["missing"], expected - 2);
    assert_eq!(results.missing.len(), expected - 2);
    // Results come in mode order, whatever order the job wrote them in.
    assert_eq!(results.results[0].mode, ResolveMode::Latest);
    assert!(!results.missing.contains(&CheckKey::of(&results.results[0])));
}

#[test]
fn merge_refuses_results_for_another_version() {
    let dir = scratch_dir("merge-version");
    let config = heapless_config(&dir);
    let versions = pin_heapless(&dir, &config);
    let jobs = dir.join("jobs");
    let mut stale = heapless_result("1.88", "thumbv7em-none-eabihf", ResolveMode::Latest);
    stale.crate_version = "0.9.1".into();
    write_job(&jobs, "job-1.88.json", "1.88", vec![stale]);
    let out_dir = dir.join("results");

    let output = tierwatch(&[
        "merge",
        "--config",
        path(&config),
        "--versions",
        path(&versions),
        "--jobs",
        path(&jobs),
        "--out-dir",
        path(&out_dir),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("checked version 0.9.1 instead of the pinned 0.9.4"),
        "{}",
        stderr(&output)
    );
    assert!(!out_dir.exists(), "nothing is written when the merge fails");
}

/// Runs `tierwatch merge` on one job file and returns its stderr, checking
/// that the merge fails and writes nothing.
fn merge_refusal(
    test_name: &str,
    file_name: &str,
    toolchain: &str,
    results: Vec<ProbeResult>,
) -> String {
    let dir = scratch_dir(test_name);
    let config = heapless_config(&dir);
    let versions = pin_heapless(&dir, &config);
    let jobs = dir.join("jobs");
    write_job(&jobs, file_name, toolchain, results);
    let out_dir = dir.join("results");

    let output = tierwatch(&[
        "merge",
        "--config",
        path(&config),
        "--versions",
        path(&versions),
        "--jobs",
        path(&jobs),
        "--out-dir",
        path(&out_dir),
    ]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(!out_dir.exists(), "nothing is written when the merge fails");
    stderr(&output)
}

#[test]
fn merge_refuses_a_job_file_named_for_no_toolchain_of_the_run() {
    let result = heapless_result("1.88", "thumbv7em-none-eabihf", ResolveMode::Latest);
    let err = merge_refusal("merge-stray-file", "job-extra.json", "1.88", vec![result]);
    assert!(err.contains("is not a job file of this run"), "{err}");
}

#[test]
fn merge_refuses_a_job_that_reports_on_another_toolchain() {
    // The 1.88 job, which runs third-party build scripts, must not be able
    // to fill in results for the 1.96 job.
    let forged = heapless_result("1.96", "thumbv7em-none-eabihf", ResolveMode::Latest);
    let err = merge_refusal(
        "merge-other-toolchain",
        "job-1.88.json",
        "1.88",
        vec![forged],
    );
    assert!(err.contains("holds a result for Rust 1.96"), "{err}");

    let result = heapless_result("1.96", "thumbv7em-none-eabihf", ResolveMode::Latest);
    let err = merge_refusal("merge-mislabelled", "job-1.88.json", "1.96", vec![result]);
    assert!(err.contains("says it is for Rust 1.96, not 1.88"), "{err}");
}

#[test]
fn matrix_refuses_a_toolchain_the_config_does_not_list() {
    let dir = scratch_dir("matrix-toolchain");
    let config = heapless_config(&dir);
    let versions = pin_heapless(&dir, &config);
    let out = dir.join("job.json");
    let output = tierwatch(&[
        "matrix",
        "--toolchain",
        "1.90",
        "--config",
        path(&config),
        "--versions",
        path(&versions),
        "--out",
        path(&out),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("Rust 1.90 is not listed"),
        "{}",
        stderr(&output)
    );
    assert!(!out.exists());
}

#[test]
fn matrix_refuses_targets_and_crates_outside_the_plan() {
    let dir = scratch_dir("matrix-plan");
    let config = heapless_config(&dir);
    let versions = pin_heapless(&dir, &config);
    let out = dir.join("job.json");
    for (flag, value, message) in [
        (
            "--target",
            "x86_64-pc-windows-msvc",
            "x86_64-pc-windows-msvc is not a build target",
        ),
        (
            "--crate",
            "serde",
            "serde is not a crate in the versions file",
        ),
    ] {
        let output = tierwatch(&[
            "matrix",
            "--toolchain",
            "1.88",
            "--config",
            path(&config),
            "--versions",
            path(&versions),
            "--out",
            path(&out),
            flag,
            value,
        ]);
        assert_eq!(output.status.code(), Some(1));
        assert!(stderr(&output).contains(message), "{}", stderr(&output));
    }
}

/// One real job: heapless on two targets with Rust 1.88, both modes.
#[test]
#[ignore = "needs network access and Rust 1.88"]
fn a_real_job_checks_every_target_and_mode() {
    let dir = scratch_dir("matrix-real");
    let config = heapless_config(&dir);
    let versions = pin_heapless(&dir, &config);
    let out = dir.join("job.json");
    let output = tierwatch(&[
        "matrix",
        "--toolchain",
        "1.88",
        "--config",
        path(&config),
        "--versions",
        path(&versions),
        "--out",
        path(&out),
        "--target",
        "thumbv7em-none-eabihf",
        "--target",
        "x86_64-unknown-linux-gnu",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));

    let job: JobFile = serde_json::from_str(&fs::read_to_string(out).unwrap()).unwrap();
    assert!(job.finished_at.is_some());
    let checked: Vec<_> = job
        .results
        .iter()
        .map(|r| (r.target.as_str(), r.mode, r.default_features, &r.outcome))
        .collect();
    assert_eq!(
        checked,
        [
            (
                "thumbv7em-none-eabihf",
                ResolveMode::Latest,
                false,
                &Outcome::Pass
            ),
            (
                "thumbv7em-none-eabihf",
                ResolveMode::MsrvAware,
                false,
                &Outcome::Pass
            ),
            (
                "x86_64-unknown-linux-gnu",
                ResolveMode::Latest,
                true,
                &Outcome::Pass
            ),
            (
                "x86_64-unknown-linux-gnu",
                ResolveMode::MsrvAware,
                true,
                &Outcome::Pass
            ),
        ]
    );
}
