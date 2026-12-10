//! Runs `tierwatch targets` end to end on saved rustc output.
//!
//! The fixtures in `tests/fixtures/rustc` are real output of the toolchains
//! in `config/toolchains.toml`, trimmed to a few targets; see the README
//! there for how to refresh them.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tierwatch_core::catalog::{TargetCatalog, Tracking, parse_target_specs};

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR is crates/tierwatch; the fixtures live at the root.
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A fresh, empty directory for one test's output.
fn scratch_dir(test_name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tierwatch-{test_name}-{}", std::process::id()));
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_targets(config: &Path, out: &Path) -> Output {
    let root = repo_root();
    Command::new(env!("CARGO_BIN_EXE_tierwatch"))
        .arg("targets")
        .arg("--config")
        .arg(config)
        .arg("--out")
        .arg(out)
        .arg("--from")
        .arg(root.join("tests/fixtures/rustc"))
        .output()
        .unwrap()
}

#[test]
fn fixture_specs_parse() {
    let json =
        fs::read_to_string(repo_root().join("tests/fixtures/rustc/all-target-specs.json")).unwrap();
    let targets = parse_target_specs(&json).unwrap();
    assert_eq!(targets.len(), 15);
    let thumb = targets
        .iter()
        .find(|t| t.triple == "thumbv7em-none-eabihf")
        .unwrap();
    assert_eq!(thumb.tier, Some(2));
    assert_eq!(thumb.std, Some(false));
}

#[test]
fn output_matches_the_saved_catalog() {
    let dir = scratch_dir("golden");
    let out = dir.join("targets.json");
    let output = run_targets(&repo_root().join("config"), &out);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let written = fs::read_to_string(&out).unwrap();
    let expected = fs::read_to_string(repo_root().join("tests/fixtures/targets.json")).unwrap();
    // Byte-for-byte, so any change to the JSON shape or sort order shows up
    // here and in review.
    assert_eq!(
        written, expected,
        "targets.json changed; if that is intended, refresh tests/fixtures/targets.json \
         as tests/fixtures/README.md describes"
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn renamed_targets_keep_their_old_names() {
    let text = fs::read_to_string(repo_root().join("tests/fixtures/targets.json")).unwrap();
    let catalog: TargetCatalog = serde_json::from_str(&text).unwrap();

    let old_name = catalog
        .targets
        .iter()
        .find(|e| e.info.triple == "aarch64-unknown-nto-qnx800")
        .unwrap();
    assert!(!old_name.in_pinned_nightly);
    assert_eq!(old_name.known_by, ["1.96", "1.92", "1.88"]);

    let new_name = catalog
        .targets
        .iter()
        .find(|e| e.info.triple == "aarch64-unknown-qnx")
        .unwrap();
    assert_eq!(new_name.known_by, ["1.100"]);
    assert_eq!(new_name.tracked, Some(Tracking::MetadataOnly));
}

#[test]
fn bad_selection_fails_without_writing() {
    let dir = scratch_dir("bad-selection");
    fs::copy(
        repo_root().join("config/toolchains.toml"),
        dir.join("toolchains.toml"),
    )
    .unwrap();
    fs::write(
        dir.join("targets.toml"),
        "build = [\"avr-none\"]\nmetadata_only = []\n",
    )
    .unwrap();
    let out = dir.join("targets.json");

    let output = run_targets(&dir, &out);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("`avr-none` cannot get build checks"),
        "{stderr}"
    );
    assert!(!out.exists());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn missing_saved_list_names_the_file() {
    let dir = scratch_dir("missing-list");
    fs::copy(
        repo_root().join("config/targets.toml"),
        dir.join("targets.toml"),
    )
    .unwrap();
    fs::write(
        dir.join("toolchains.toml"),
        "nightly = \"nightly-2026-12-09\"\nstable = [\"1.80\"]\n",
    )
    .unwrap();

    let output = run_targets(&dir, &dir.join("targets.json"));
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("target-list-1.80.txt"), "{stderr}");
    fs::remove_dir_all(&dir).unwrap();
}
