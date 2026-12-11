//! The crates that get build checks, from `config/crates.toml`.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;

use crate::index::CrateName;

/// `config/crates.toml` as written, before any checks.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrateListConfig {
    /// One `[[crate]]` table per crate, in the order the site shows them.
    #[serde(rename = "crate", default)]
    pub crates: Vec<CrateEntryConfig>,
}

/// One `[[crate]]` table as written.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrateEntryConfig {
    /// Crate name on crates.io.
    pub name: String,
    /// Heading the crate appears under on the site.
    pub group: String,
}

/// One checked crate entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrateEntry {
    /// Crate name on crates.io.
    pub name: CrateName,
    /// Heading the crate appears under on the site.
    pub group: String,
}

/// Everything wrong with a [`CrateListConfig`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrateListError {
    problems: Vec<String>,
}

impl CrateListError {
    /// One sentence per problem found.
    #[must_use]
    pub fn problems(&self) -> &[String] {
        &self.problems
    }
}

impl fmt::Display for CrateListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid crate list: {}", self.problems.join("; "))
    }
}

impl std::error::Error for CrateListError {}

impl CrateListConfig {
    /// Checks every entry and keeps the order as written.
    ///
    /// Every problem is reported at once, so one edit can fix them all.
    ///
    /// # Errors
    ///
    /// Returns an error if the list is empty, a name is not a crate name, a
    /// group is blank, or a crate is listed twice. crates.io treats `-` and
    /// `_` and upper and lower case as the same name, so `once-cell` and
    /// `once_cell` count as one crate.
    pub fn validate(&self) -> Result<Vec<CrateEntry>, CrateListError> {
        let mut problems = Vec::new();
        if self.crates.is_empty() {
            problems.push("the list has no [[crate]] entries".to_owned());
        }

        // Maps the crates.io form of each name to the name as first written.
        let mut seen: BTreeMap<String, &str> = BTreeMap::new();
        let mut entries = Vec::with_capacity(self.crates.len());
        for entry in &self.crates {
            let name = match entry.name.parse::<CrateName>() {
                Ok(name) => name,
                Err(error) => {
                    problems.push(error.to_string());
                    continue;
                }
            };
            if let Some(first) = seen.insert(crates_io_key(&entry.name), &entry.name) {
                problems.push(if first == entry.name {
                    format!("`{}` is listed twice", entry.name)
                } else {
                    format!(
                        "`{}` and `{first}` are the same crate on crates.io",
                        entry.name
                    )
                });
                continue;
            }
            let group = entry.group.trim();
            if group.is_empty() {
                problems.push(format!("`{}` has an empty group", entry.name));
                continue;
            }
            entries.push(CrateEntry {
                name,
                group: group.to_owned(),
            });
        }

        if problems.is_empty() {
            Ok(entries)
        } else {
            Err(CrateListError { problems })
        }
    }
}

/// The form crates.io compares names in: lower case, with `_` read as `-`.
fn crates_io_key(name: &str) -> String {
    name.to_ascii_lowercase().replace('_', "-")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(entries: &[(&str, &str)]) -> CrateListConfig {
        CrateListConfig {
            crates: entries
                .iter()
                .map(|(name, group)| CrateEntryConfig {
                    name: (*name).to_owned(),
                    group: (*group).to_owned(),
                })
                .collect(),
        }
    }

    #[test]
    fn the_shipped_list_has_fifty_valid_crates() {
        let text = include_str!("../../../config/crates.toml");
        let config: CrateListConfig = toml::from_str(text).unwrap();
        let entries = config.validate().unwrap();
        assert_eq!(entries.len(), 50);
    }

    #[test]
    fn toml_parses_and_keeps_order() {
        let text = "[[crate]]\nname = \"serde\"\ngroup = \"Serialization\"\n\n\
                    [[crate]]\nname = \"heapless\"\ngroup = \" Collections \"\n";
        let config: CrateListConfig = toml::from_str(text).unwrap();
        let entries = config.validate().unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["serde", "heapless"]);
        // Surrounding blanks in a group are dropped.
        assert_eq!(entries[1].group, "Collections");
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let text = "[[crate]]\nname = \"serde\"\ngroup = \"x\"\nfeatures = [\"derive\"]\n";
        assert!(toml::from_str::<CrateListConfig>(text).is_err());
    }

    #[test]
    fn every_problem_is_reported_at_once() {
        let error = config(&[
            ("serde", "A"),
            ("../x", "A"),
            ("once_cell", "B"),
            ("Once-Cell", "B"),
            ("serde", "A"),
            ("heapless", "  "),
        ])
        .validate()
        .unwrap_err();
        let problems = error.problems();
        assert_eq!(problems.len(), 4, "{problems:?}");
        assert!(problems[0].contains("`../x` is not a crate name"));
        assert!(problems[1].contains("`Once-Cell` and `once_cell` are the same crate"));
        assert!(problems[2].contains("`serde` is listed twice"));
        assert!(problems[3].contains("`heapless` has an empty group"));
    }

    #[test]
    fn empty_list_is_rejected() {
        let config: CrateListConfig = toml::from_str("").unwrap();
        let error = config.validate().unwrap_err();
        assert_eq!(error.problems(), ["the list has no [[crate]] entries"]);
    }
}
