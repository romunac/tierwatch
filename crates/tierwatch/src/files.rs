//! Reading and writing the config and JSON files every step uses.

use std::fs;
use std::path::Path;

use anyhow::Context;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Reads a whole text file.
pub fn read_file(path: &Path) -> anyhow::Result<String> {
    fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))
}

/// Reads and parses a TOML file.
pub fn read_toml<T: DeserializeOwned>(path: &Path) -> anyhow::Result<T> {
    let text = read_file(path)?;
    toml::from_str(&text).with_context(|| format!("{} is not valid", path.display()))
}

/// Reads and parses a JSON file.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> anyhow::Result<T> {
    let text = read_file(path)?;
    serde_json::from_str(&text).with_context(|| format!("{} is not valid", path.display()))
}

/// How a JSON file is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// Indented, for files people read and diff.
    Pretty,
    /// One line, for large files that programs read.
    Compact,
}

/// Writes a value as JSON with a final newline, creating the directory it
/// goes in if needed.
///
/// The file is written next to its final name and then renamed, so a reader
/// never sees half a file, even if the process is stopped while writing.
pub fn write_json<T: Serialize>(path: &Path, value: &T, layout: Layout) -> anyhow::Result<()> {
    let mut json = match layout {
        Layout::Pretty => serde_json::to_string_pretty(value),
        Layout::Compact => serde_json::to_string(value),
    }
    .with_context(|| format!("serializing {}", path.display()))?;
    json.push('\n');

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create {}", parent.display()))?;
    }
    let mut partial = path.as_os_str().to_owned();
    partial.push(".partial");
    let partial = Path::new(&partial);
    fs::write(partial, json).with_context(|| format!("could not write {}", partial.display()))?;
    fs::rename(partial, path).with_context(|| format!("could not write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::WorkDir;

    #[test]
    fn json_round_trips_and_leaves_no_partial_file() {
        let dir = WorkDir::create().unwrap();
        let path = dir.path().join("new/value.json");
        write_json(&path, &vec![1, 2], Layout::Compact).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "[1,2]\n");
        write_json(&path, &vec![3], Layout::Pretty).unwrap();
        assert_eq!(read_json::<Vec<u32>>(&path).unwrap(), [3]);
        let names: Vec<_> = fs::read_dir(dir.path().join("new")).unwrap().collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn errors_name_the_file() {
        let error = read_json::<Vec<u32>>(Path::new("no/such/file.json")).unwrap_err();
        assert!(
            format!("{error:#}").contains("no/such/file.json"),
            "{error:#}"
        );
    }
}
