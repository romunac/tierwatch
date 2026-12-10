//! `tierwatch targets`: builds `targets.json` from rustc's own output.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use serde::de::DeserializeOwned;
use tierwatch_core::catalog::{
    TargetCatalog, TargetSelection, build_catalog, parse_target_list, parse_target_specs,
};
use tierwatch_core::toolchain::{RustVersion, ToolchainConfig, Toolchains};

/// File name of the nightly's target specs in a `--from` directory.
const SAVED_SPECS_FILE: &str = "all-target-specs.json";

/// Options for `tierwatch targets`.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct TargetsArgs {
    /// Directory that holds toolchains.toml and targets.toml
    #[arg(long, value_name = "DIR", default_value = "config")]
    pub config: PathBuf,

    /// File to write the catalog to
    #[arg(long, value_name = "FILE", default_value = "targets.json")]
    pub out: PathBuf,

    /// Read saved rustc output from DIR instead of running rustc: the nightly's
    /// all-target-specs.json and one target-list-<VERSION>.txt per stable
    /// toolchain
    #[arg(long, value_name = "DIR")]
    pub from: Option<PathBuf>,
}

/// Where the rustc output comes from.
enum Source<'a> {
    /// Run rustc through rustup's `+toolchain` syntax.
    Rustc,
    /// Read files saved earlier, for tests and for runs without toolchains.
    Saved(&'a Path),
}

impl Source<'_> {
    fn target_specs_json(&self, nightly: &str) -> anyhow::Result<String> {
        match self {
            Source::Rustc => run_rustc(
                nightly,
                &["-Z", "unstable-options", "--print", "all-target-specs-json"],
            ),
            Source::Saved(dir) => read_file(&dir.join(SAVED_SPECS_FILE)),
        }
    }

    fn target_list(&self, toolchain: RustVersion) -> anyhow::Result<String> {
        match self {
            Source::Rustc => run_rustc(&toolchain.to_string(), &["--print", "target-list"]),
            Source::Saved(dir) => read_file(&saved_target_list_path(dir, toolchain)),
        }
    }
}

/// Where a `--from` directory keeps one toolchain's target list.
fn saved_target_list_path(dir: &Path, toolchain: RustVersion) -> PathBuf {
    dir.join(format!("target-list-{toolchain}.txt"))
}

/// Builds the catalog and writes it to `args.out`.
///
/// Returns a one-line summary for the terminal.
///
/// # Errors
///
/// Fails if a config file is missing or invalid, if rustc or a saved file
/// cannot be read, if the catalog does not fit the config, or if the output
/// cannot be written.
pub fn run(args: &TargetsArgs) -> anyhow::Result<String> {
    let toolchains = load_toolchains(&args.config.join("toolchains.toml"))?;
    let selection: TargetSelection = read_toml(&args.config.join("targets.toml"))?;
    let source = match &args.from {
        Some(dir) => Source::Saved(dir),
        None => Source::Rustc,
    };

    let specs = parse_target_specs(&source.target_specs_json(&toolchains.nightly)?)
        .with_context(|| format!("reading the target specs of {}", toolchains.nightly))?;

    let mut target_lists = Vec::with_capacity(toolchains.stable.len());
    for &version in &toolchains.stable {
        let list = parse_target_list(&source.target_list(version)?)
            .with_context(|| format!("reading the target list of Rust {version}"))?;
        target_lists.push((version, list));
    }

    let catalog = build_catalog(&toolchains.nightly, specs, &target_lists, &selection)?;
    write_json(&args.out, &catalog)?;
    Ok(summary(&catalog, &args.out))
}

fn load_toolchains(path: &Path) -> anyhow::Result<Toolchains> {
    let config: ToolchainConfig = read_toml(path)?;
    config
        .validate()
        .with_context(|| format!("checking {}", path.display()))
}

fn read_file(path: &Path) -> anyhow::Result<String> {
    fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))
}

fn read_toml<T: DeserializeOwned>(path: &Path) -> anyhow::Result<T> {
    let text = read_file(path)?;
    toml::from_str(&text).with_context(|| format!("{} is not valid", path.display()))
}

/// Runs `rustc +<toolchain> <args>` and returns what it printed.
fn run_rustc(toolchain: &str, args: &[&str]) -> anyhow::Result<String> {
    let command_line = format!("rustc +{toolchain} {}", args.join(" "));
    let output = Command::new("rustc")
        .arg(format!("+{toolchain}"))
        .args(args)
        .output()
        .with_context(|| format!("could not start `{command_line}`; is rustup's rustc on PATH?"))?;
    if !output.status.success() {
        bail!(
            "`{command_line}` failed ({}): {}\n\
             If the toolchain is missing, install it with \
             `rustup toolchain install {toolchain} --profile minimal`",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    String::from_utf8(output.stdout)
        .with_context(|| format!("`{command_line}` printed text that is not UTF-8"))
}

fn write_json(path: &Path, catalog: &TargetCatalog) -> anyhow::Result<()> {
    // Pretty-printed with a final newline, so diffs between runs stay readable.
    let mut json = serde_json::to_string_pretty(catalog).context("serializing the catalog")?;
    json.push('\n');
    fs::write(path, json).with_context(|| format!("could not write {}", path.display()))
}

fn summary(catalog: &TargetCatalog, out: &Path) -> String {
    let tracked = catalog
        .targets
        .iter()
        .filter(|entry| entry.tracked.is_some())
        .count();
    format!(
        "wrote {}: {} targets ({tracked} tracked) from {} and Rust {}",
        out.display(),
        catalog.targets.len(),
        catalog.nightly,
        catalog.stable_toolchains.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_target_lists_are_named_by_version() {
        let path = saved_target_list_path(Path::new("saved"), "1.100".parse().unwrap());
        assert_eq!(path, Path::new("saved").join("target-list-1.100.txt"));
    }

    #[test]
    fn summary_counts_targets_and_names_toolchains() {
        let catalog = TargetCatalog {
            nightly: "nightly-2026-12-09".into(),
            stable_toolchains: vec!["1.100".into(), "1.88".into()],
            targets: Vec::new(),
        };
        assert_eq!(
            summary(&catalog, Path::new("targets.json")),
            "wrote targets.json: 0 targets (0 tracked) from nightly-2026-12-09 and Rust 1.100, 1.88"
        );
    }
}
