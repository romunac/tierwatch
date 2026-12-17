//! Finds the compiler a project pins, for `tierwatch lockfile` run without
//! `--toolchain`.
//!
//! A project pins its compiler in `rust-toolchain.toml` (or the older
//! `rust-toolchain` file), and declares the oldest one it supports as
//! `rust-version` in `Cargo.toml`. The pinned compiler is the one that
//! builds the project, so it comes first.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use tierwatch_core::toolchain::RustVersion;

use crate::files::read_file;

/// A compiler version found in a project file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectToolchain {
    /// The version as written, such as `1.88` or `1.88.0`.
    pub version: String,
    /// The file it was read from.
    pub source: PathBuf,
}

/// Looks in `dir`, the directory that holds the project's `Cargo.lock`, for
/// the compiler the project pins or declares.
///
/// # Errors
///
/// Fails if a file that is there cannot be read or parsed, if the pinned
/// channel is not a version number (such as `stable` or a nightly), or if
/// no file names a version.
pub fn find(dir: &Path) -> anyhow::Result<ProjectToolchain> {
    for name in ["rust-toolchain.toml", "rust-toolchain"] {
        let path = dir.join(name);
        if !path.is_file() {
            continue;
        }
        let text = read_file(&path)?;
        let channel = toolchain_file_channel(&text)
            .with_context(|| format!("{} is not valid", path.display()))?;
        if channel.parse::<RustVersion>().is_err() {
            bail!(
                "{} pins the channel \"{channel}\", which is not a stable version number; \
                 pass the compiler to check with --toolchain, such as --toolchain 1.88",
                path.display()
            );
        }
        return Ok(ProjectToolchain {
            version: channel,
            source: path,
        });
    }

    let manifest = dir.join("Cargo.toml");
    if manifest.is_file() {
        let text = read_file(&manifest)?;
        if let Some(version) = manifest_rust_version(&text)
            .with_context(|| format!("{} is not valid", manifest.display()))?
        {
            return Ok(ProjectToolchain {
                version,
                source: manifest,
            });
        }
    }
    bail!(
        "found no compiler version in rust-toolchain.toml, rust-toolchain or the rust-version \
         of Cargo.toml in {}; pass one with --toolchain, such as --toolchain 1.88",
        display_dir(dir)
    )
}

/// The targets listed in `rust-toolchain.toml` in `dir`, with the file's
/// path. `None` when there is no such file or it lists no targets.
///
/// # Errors
///
/// Fails if the file is there but cannot be read or parsed.
pub fn find_targets(dir: &Path) -> anyhow::Result<Option<(Vec<String>, PathBuf)>> {
    let path = dir.join("rust-toolchain.toml");
    if !path.is_file() {
        return Ok(None);
    }
    let text = read_file(&path)?;
    let targets = toolchain_file_targets(&text)
        .with_context(|| format!("{} is not valid", path.display()))?;
    Ok((!targets.is_empty()).then_some((targets, path)))
}

/// The `[toolchain] targets` of a `rust-toolchain.toml`; empty when it lists
/// none.
fn toolchain_file_targets(text: &str) -> anyhow::Result<Vec<String>> {
    let value: toml::Table = toml::from_str(text)?;
    let Some(targets) = value.get("toolchain").and_then(|t| t.get("targets")) else {
        return Ok(Vec::new());
    };
    targets
        .as_array()
        .context("[toolchain] targets is not a list")?
        .iter()
        .map(|t| {
            t.as_str()
                .map(str::to_owned)
                .context("[toolchain] targets holds something other than a target name")
        })
        .collect()
}

/// "the current directory" for an empty path, else the path.
fn display_dir(dir: &Path) -> String {
    if dir.as_os_str().is_empty() {
        "the current directory".to_owned()
    } else {
        dir.display().to_string()
    }
}

/// The channel of a toolchain file: `[toolchain] channel = "1.88"` in TOML,
/// or the legacy form whose whole content is the channel name.
fn toolchain_file_channel(text: &str) -> anyhow::Result<String> {
    let trimmed = text.trim();
    let is_legacy =
        !trimmed.is_empty() && !trimmed.contains(['\n', '=', '[']) && !trimmed.starts_with('#');
    if is_legacy {
        return Ok(trimmed.to_owned());
    }
    let value: toml::Table = toml::from_str(text)?;
    value
        .get("toolchain")
        .and_then(|t| t.get("channel"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .context("it has no [toolchain] channel")
}

/// The `rust-version` of a manifest's package, or of its workspace when the
/// manifest is a workspace root. `None` when neither declares one as a
/// string; a package that inherits it from the workspace finds it there.
fn manifest_rust_version(text: &str) -> anyhow::Result<Option<String>> {
    let manifest: toml::Table = toml::from_str(text)?;
    let package = manifest
        .get("package")
        .and_then(|p| p.get("rust-version"))
        .and_then(toml::Value::as_str);
    let workspace = manifest
        .get("workspace")
        .and_then(|w| w.get("package"))
        .and_then(|p| p.get("rust-version"))
        .and_then(toml::Value::as_str);
    Ok(package.or(workspace).map(str::to_owned))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn scratch_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tierwatch-project-toolchain-{name}-{}",
            std::process::id()
        ));
        if dir.exists() {
            fs::remove_dir_all(&dir).unwrap();
        }
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn toolchain_files_name_their_channel() {
        let toml = "[toolchain]\nchannel = \"1.88.0\"\ntargets = [\"thumbv7em-none-eabihf\"]\n";
        assert_eq!(toolchain_file_channel(toml).unwrap(), "1.88.0");
        assert_eq!(toolchain_file_channel("1.88\n").unwrap(), "1.88");
        assert_eq!(
            toolchain_file_channel("nightly-2026-12-09").unwrap(),
            "nightly-2026-12-09"
        );
        assert!(toolchain_file_channel("[toolchain]\nprofile = \"minimal\"\n").is_err());
        assert!(toolchain_file_channel("").is_err());
    }

    #[test]
    fn toolchain_files_may_list_targets() {
        let toml = "[toolchain]\nchannel = \"1.88\"\ntargets = [\"thumbv7em-none-eabihf\", \
                    \"wasm32-unknown-unknown\"]\n";
        assert_eq!(
            toolchain_file_targets(toml).unwrap(),
            ["thumbv7em-none-eabihf", "wasm32-unknown-unknown"]
        );
        assert!(
            toolchain_file_targets("[toolchain]\nchannel = \"1.88\"\n")
                .unwrap()
                .is_empty()
        );
        assert!(toolchain_file_targets("[toolchain]\ntargets = \"thumbv6m-none-eabi\"\n").is_err());
    }

    #[test]
    fn manifests_declare_their_rust_version() {
        let package = "[package]\nname = \"a\"\nrust-version = \"1.85\"\n";
        assert_eq!(
            manifest_rust_version(package).unwrap().as_deref(),
            Some("1.85")
        );
        let workspace = "[workspace]\nmembers = []\n[workspace.package]\nrust-version = \"1.80\"\n";
        assert_eq!(
            manifest_rust_version(workspace).unwrap().as_deref(),
            Some("1.80")
        );
        let inherited = "[package]\nname = \"a\"\nrust-version.workspace = true\n";
        assert_eq!(manifest_rust_version(inherited).unwrap(), None);
        assert_eq!(
            manifest_rust_version("[package]\nname = \"a\"\n").unwrap(),
            None
        );
    }

    #[test]
    fn the_pinned_toolchain_comes_before_the_declared_rust_version() {
        let dir = scratch_dir("order");
        fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"a\"\nrust-version = \"1.80\"\n",
        )
        .unwrap();
        let found = find(&dir).unwrap();
        assert_eq!(found.version, "1.80");
        assert_eq!(found.source, dir.join("Cargo.toml"));

        fs::write(
            dir.join("rust-toolchain.toml"),
            "[toolchain]\nchannel = \"1.88\"\n",
        )
        .unwrap();
        let found = find(&dir).unwrap();
        assert_eq!(found.version, "1.88");
        assert_eq!(found.source, dir.join("rust-toolchain.toml"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_channel_that_is_not_a_version_asks_for_one() {
        let dir = scratch_dir("stable");
        fs::write(
            dir.join("rust-toolchain.toml"),
            "[toolchain]\nchannel = \"stable\"\n",
        )
        .unwrap();
        let error = find(&dir).unwrap_err().to_string();
        assert!(error.contains("pins the channel \"stable\""), "{error}");
        assert!(error.contains("--toolchain"), "{error}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_version_anywhere_asks_for_one() {
        let dir = scratch_dir("none");
        let error = find(&dir).unwrap_err().to_string();
        assert!(error.starts_with("found no compiler version"), "{error}");
        assert_eq!(
            display_dir(Path::new("")),
            "the current directory".to_owned()
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
