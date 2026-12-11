//! Runs `tierwatch probe` as a user would.
//!
//! The default tests need no network and no extra toolchain: they read the
//! saved index file in `tests/fixtures/index` and stop before any build. The
//! ignored test runs the real milestone M2 check; run it with
//! `cargo test -p tierwatch --test probe_cli -- --ignored` after
//! `rustup toolchain install 1.78 --profile minimal`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tierwatch_core::{Outcome, ProbeResult, ResolveMode};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run_probe(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tierwatch"))
        .arg("probe")
        .args(args)
        .output()
        .unwrap()
}

fn saved_index() -> String {
    repo_root()
        .join("tests/fixtures/index/heapless")
        .to_string_lossy()
        .into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn yanked_versions_are_refused_before_any_build() {
    let index = saved_index();
    let output = run_probe(&[
        "heapless",
        "--target",
        "thumbv7em-none-eabihf",
        "--toolchain",
        "1.78",
        "--index-file",
        &index,
        "--crate-version",
        "0.9.0",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("heapless 0.9.0 is yanked"),
        "{}",
        stderr(&output)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
}

#[test]
fn unknown_versions_are_refused() {
    let index = saved_index();
    let output = run_probe(&[
        "heapless",
        "--target",
        "thumbv7em-none-eabihf",
        "--toolchain",
        "1.78",
        "--index-file",
        &index,
        "--crate-version",
        "0.8.1",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("heapless 0.8.1 is not on crates.io"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn missing_toolchain_is_an_error_not_a_result() {
    // No real toolchain is called 1.999, so rustup reports it as missing.
    let index = saved_index();
    let output = run_probe(&[
        "heapless",
        "--target",
        "thumbv7em-none-eabihf",
        "--toolchain",
        "1.999",
        "--index-file",
        &index,
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("Rust 1.999 is not installed"),
        "{}",
        stderr(&output)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
}

#[test]
fn old_toolchains_are_usage_errors() {
    let output = run_probe(&[
        "heapless",
        "--target",
        "thumbv7em-none-eabihf",
        "--toolchain",
        "1.77",
    ]);
    assert_eq!(output.status.code(), Some(64));
    assert!(
        stderr(&output).contains("older than the oldest supported toolchain"),
        "{}",
        stderr(&output)
    );
}

/// Milestone M2: the README's example prints one result.
#[test]
#[ignore = "needs network access and Rust 1.78"]
fn milestone_example_prints_one_result() {
    let output = run_probe(&[
        "heapless",
        "--target",
        "thumbv7em-none-eabihf",
        "--toolchain",
        "1.78",
        "--mode",
        "msrv-aware",
        "--crate-version",
        "0.8.0",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let result: ProbeResult = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result.crate_name, "heapless");
    assert_eq!(result.crate_version, "0.8.0");
    assert_eq!(result.declared_rust_version, None);
    assert_eq!(result.toolchain, "1.78");
    assert_eq!(result.target, "thumbv7em-none-eabihf");
    assert_eq!(result.mode, ResolveMode::MsrvAware);
    assert!(!result.default_features);
    assert_eq!(result.outcome, Outcome::Pass);
}
