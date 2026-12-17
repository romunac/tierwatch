//! Runs `tierwatch lockfile` on a small lockfile and results file.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tierwatch_core::matrix::{PinnedCrate, ReleaseForToolchain, ResultsFile};
use tierwatch_core::{Outcome, ProbeResult, ResolveMode};

const TARGETS: [&str; 2] = ["thumbv6m-none-eabi", "thumbv7em-none-eabihf"];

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

fn path(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// `lock_api` 0.5.0 fails on Rust 1.88 everywhere; heapless 0.9.4 builds.
fn results() -> ResultsFile {
    let mut results = Vec::new();
    for (krate, version, outcome) in [
        (
            "lock_api",
            "0.5.0",
            Outcome::CompileError {
                first_error: "error[E0658]: use of unstable library feature".into(),
            },
        ),
        ("heapless", "0.9.4", Outcome::Pass),
    ] {
        for target in TARGETS {
            for mode in ResolveMode::ALL {
                results.push(ProbeResult {
                    crate_name: krate.into(),
                    crate_version: version.into(),
                    declared_rust_version: None,
                    toolchain: "1.88".into(),
                    target: target.into(),
                    mode,
                    default_features: false,
                    outcome: outcome.clone(),
                    duration_ms: 1,
                    checked_at: "2026-12-14T05:00:00Z".into(),
                });
            }
        }
    }
    ResultsFile {
        format: 1,
        date: "2026-12-14".into(),
        versions_picked_at: "2026-12-14T04:20:00Z".into(),
        toolchains: vec!["1.88".into()],
        targets: TARGETS.iter().map(|t| (*t).to_owned()).collect(),
        crates: vec![
            PinnedCrate {
                name: "lock_api".into(),
                version: "0.5.0".into(),
                declared_rust_version: Some("1.95".into()),
                group: "Concurrency and async".into(),
                releases_for_older_toolchains: vec![ReleaseForToolchain {
                    toolchain: "1.88".into(),
                    version: Some("0.4.14".into()),
                    declared_rust_version: Some("1.71.0".into()),
                }],
            },
            PinnedCrate {
                name: "heapless".into(),
                version: "0.9.4".into(),
                declared_rust_version: Some("1.88".into()),
                group: "Collections".into(),
                releases_for_older_toolchains: Vec::new(),
            },
        ],
        expected_checks: 8,
        summary: BTreeMap::from([("compile-error".to_owned(), 4), ("pass".to_owned(), 4)]),
        missing: Vec::new(),
        results,
    }
}

const LOCKFILE: &str = r#"version = 4

[[package]]
name = "firmware"
version = "0.1.0"

[[package]]
name = "heapless"
version = "0.9.4"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "lock_api"
version = "0.4.14"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "scopeguard"
version = "1.2.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;

#[test]
fn lockfile_reports_the_checked_crates() {
    let dir = scratch_dir("lockfile-report");
    let lockfile = dir.join("Cargo.lock");
    let results_file = dir.join("2026-12-14.json");
    fs::write(&lockfile, LOCKFILE).unwrap();
    fs::write(&results_file, serde_json::to_string(&results()).unwrap()).unwrap();

    let output = tierwatch(&[
        "lockfile",
        "--lockfile",
        path(&lockfile),
        "--toolchain",
        "1.88",
        "--results",
        path(&results_file),
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "Weekly run of 2026-12-14, Rust 1.88, 2 targets: 2 of the 3 crates.io packages in the \
         lockfile are among the 2 crates tierwatch checks.\n\
         \n\
         heapless 0.9.4: tierwatch checked this version (declares Rust 1.88), which builds on \
         all 2 targets.\n\
         \n\
         lock_api 0.4.14: tierwatch checked 0.5.0 (declares Rust 1.95), which fails on all 2 \
         targets.\n  The newest release that declares support for Rust 1.88 is 0.4.14, the one \
         you have; tierwatch has not checked it.\n"
    );

    let output = tierwatch(&[
        "lockfile",
        "--lockfile",
        path(&lockfile),
        "--toolchain",
        "1.85",
        "--results",
        path(&results_file),
    ]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("the results do not cover Rust 1.85; they cover 1.88")
    );
}

#[test]
fn deny_failures_counts_only_the_locked_version() {
    let dir = scratch_dir("lockfile-deny");
    let lockfile = dir.join("Cargo.lock");
    let results_file = dir.join("2026-12-14.json");
    fs::write(&results_file, serde_json::to_string(&results()).unwrap()).unwrap();
    let run = |lock: &str| {
        fs::write(&lockfile, lock).unwrap();
        tierwatch(&[
            "lockfile",
            "--lockfile",
            path(&lockfile),
            "--toolchain",
            "1.88",
            "--results",
            path(&results_file),
            "--deny-failures",
        ])
        .status
        .code()
    };
    // lock_api 0.4.14 is not the failing 0.5.0, so nothing is denied.
    assert_eq!(run(LOCKFILE), Some(0));
    assert_eq!(run(&LOCKFILE.replace("0.4.14", "0.5.0")), Some(2));
}

#[test]
fn json_output_lists_the_checked_dependencies() {
    let dir = scratch_dir("lockfile-json");
    let lockfile = dir.join("Cargo.lock");
    let results_file = dir.join("2026-12-14.json");
    fs::write(&lockfile, LOCKFILE).unwrap();
    fs::write(&results_file, serde_json::to_string(&results()).unwrap()).unwrap();
    let output = tierwatch(&[
        "lockfile",
        "--lockfile",
        path(&lockfile),
        "--toolchain",
        "1.88",
        "--target",
        "thumbv6m-none-eabi",
        "--results",
        path(&results_file),
        "--json",
    ]);
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["results_date"], "2026-12-14");
    assert_eq!(report["targets"], serde_json::json!(["thumbv6m-none-eabi"]));
    assert_eq!(report["crates_io_packages"], 3);
    let lock_api = &report["dependencies"][1];
    assert_eq!(lock_api["name"], "lock_api");
    assert_eq!(lock_api["checked_version"], "0.5.0");
    assert_eq!(
        lock_api["fails_on"],
        serde_json::json!(["thumbv6m-none-eabi"])
    );
    assert_eq!(lock_api["release_for_toolchain"]["version"], "0.4.14");
}

#[test]
fn a_missing_lockfile_says_how_to_point_at_one() {
    let dir = scratch_dir("lockfile-missing");
    let missing = dir.join("Cargo.lock");
    let output = tierwatch(&[
        "lockfile",
        "--toolchain",
        "1.88",
        "--lockfile",
        path(&missing),
        "--results",
        path(&dir.join("results.json")),
    ]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("does not exist"), "{stderr}");
    assert!(stderr.contains("--lockfile PATH"), "{stderr}");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn without_toolchain_the_project_pin_is_used() {
    let dir = scratch_dir("lockfile-pinned");
    let lockfile = dir.join("Cargo.lock");
    let results_file = dir.join("2026-12-14.json");
    fs::write(&lockfile, LOCKFILE).unwrap();
    fs::write(&results_file, serde_json::to_string(&results()).unwrap()).unwrap();
    fs::write(
        dir.join("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.88.0\"\n",
    )
    .unwrap();

    let output = tierwatch(&[
        "lockfile",
        "--lockfile",
        path(&lockfile),
        "--results",
        path(&results_file),
        "--json",
    ]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        stderr.contains("checking Rust 1.88.0, from") && stderr.contains("rust-toolchain.toml"),
        "{stderr}"
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["toolchain"], "1.88.0");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn without_targets_the_toolchain_file_targets_are_used() {
    let dir = scratch_dir("lockfile-pinned-targets");
    let lockfile = dir.join("Cargo.lock");
    let results_file = dir.join("2026-12-14.json");
    fs::write(&lockfile, LOCKFILE).unwrap();
    fs::write(&results_file, serde_json::to_string(&results()).unwrap()).unwrap();
    fs::write(
        dir.join("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.88\"\ntargets = [\"thumbv6m-none-eabi\", \"wasm32-unknown-unknown\"]\n",
    )
    .unwrap();

    let output = tierwatch(&[
        "lockfile",
        "--lockfile",
        path(&lockfile),
        "--results",
        path(&results_file),
    ]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        stderr.contains("checking thumbv6m-none-eabi, from"),
        "{stderr}"
    );
    assert!(
        stderr.contains("also lists wasm32-unknown-unknown, which tierwatch does not check"),
        "{stderr}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.starts_with("Weekly run of 2026-12-14, Rust 1.88, 1 target:"),
        "{stdout}"
    );

    // An explicit --target wins over the file.
    let output = tierwatch(&[
        "lockfile",
        "--lockfile",
        path(&lockfile),
        "--results",
        path(&results_file),
        "--target",
        "thumbv7em-none-eabihf",
    ]);
    assert!(output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 target:")
            && !String::from_utf8_lossy(&output.stderr).contains("wasm32")
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_lockfile_with_no_checked_crate_says_how_to_ask_for_one() {
    let dir = scratch_dir("lockfile-none-checked");
    let lockfile = dir.join("Cargo.lock");
    let results_file = dir.join("2026-12-14.json");
    fs::write(
        &lockfile,
        "version = 4\n\n[[package]]\nname = \"rand\"\nversion = \"0.9.2\"\n\
         source = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
    )
    .unwrap();
    fs::write(&results_file, serde_json::to_string(&results()).unwrap()).unwrap();

    let output = tierwatch(&[
        "lockfile",
        "--lockfile",
        path(&lockfile),
        "--toolchain",
        "1.88",
        "--results",
        path(&results_file),
    ]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("0 of the 1 crates.io packages"), "{stdout}");
    assert!(
        stdout.contains("issues/new?template=add-target-or-crate.yml"),
        "{stdout}"
    );
    fs::remove_dir_all(&dir).unwrap();
}
