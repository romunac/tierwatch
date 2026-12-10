//! The target catalog: every target the pinned nightly describes, and which
//! stable toolchains know each one.
//!
//! The inputs are the raw text of two rustc commands, so the catalog can be
//! rebuilt from saved output without any toolchain installed:
//!
//! - `rustc +<nightly> -Z unstable-options --print all-target-specs-json`
//! - `rustc +<stable> --print target-list`, once per stable toolchain

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::toolchain::RustVersion;
use crate::{LibrarySupport, TargetInfo};

/// Why the nightly's target spec JSON could not be read.
#[derive(Debug)]
pub enum SpecsError {
    /// The text is not the JSON object rustc prints.
    Json(serde_json::Error),
    /// The JSON object has no targets, which rustc never prints.
    NoTargets,
}

impl fmt::Display for SpecsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpecsError::Json(error) => write!(f, "target spec JSON is not valid: {error}"),
            SpecsError::NoTargets => write!(f, "target spec JSON lists no targets"),
        }
    }
}

impl std::error::Error for SpecsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SpecsError::Json(error) => Some(error),
            SpecsError::NoTargets => None,
        }
    }
}

// Only `metadata` is read; serde skips the many other spec fields, so new
// fields in a later nightly cannot break parsing.
#[derive(Deserialize)]
struct RawSpec {
    metadata: Option<RawMetadata>,
}

#[derive(Deserialize)]
struct RawMetadata {
    description: Option<String>,
    tier: Option<u8>,
    host_tools: Option<bool>,
    std: Option<bool>,
    standard_library_support: Option<LibrarySupport>,
}

/// Reads the output of `--print all-target-specs-json`, sorted by triple.
///
/// # Errors
///
/// Returns [`SpecsError::Json`] if the text is not a JSON object of target
/// specs, and [`SpecsError::NoTargets`] if the object is empty.
pub fn parse_target_specs(json: &str) -> Result<Vec<TargetInfo>, SpecsError> {
    // A BTreeMap keeps the triples sorted, which keeps the output stable.
    let specs: BTreeMap<String, RawSpec> = serde_json::from_str(json).map_err(SpecsError::Json)?;
    if specs.is_empty() {
        return Err(SpecsError::NoTargets);
    }
    Ok(specs
        .into_iter()
        .map(|(triple, spec)| match spec.metadata {
            None => TargetInfo::unknown(triple),
            Some(metadata) => TargetInfo {
                triple,
                tier: metadata.tier,
                std: metadata.std,
                host_tools: metadata.host_tools,
                description: metadata.description,
                standard_library_support: metadata.standard_library_support,
            },
        })
        .collect())
}

/// Why the output of `--print target-list` could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetListError {
    /// A line is not a target triple, for example an error message.
    InvalidLine {
        /// Line number, counting from 1.
        number: usize,
        /// The line as read.
        text: String,
    },
    /// The output has no targets, which rustc never prints.
    NoTargets,
}

impl fmt::Display for TargetListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TargetListError::InvalidLine { number, text } => {
                write!(
                    f,
                    "line {number} of the target list is not a target triple: `{text}`"
                )
            }
            TargetListError::NoTargets => write!(f, "the target list is empty"),
        }
    }
}

impl std::error::Error for TargetListError {}

/// Reads the output of `rustc --print target-list`: one triple per line.
///
/// # Errors
///
/// Returns an error if a non-blank line is not a plausible triple, or if
/// there are no triples at all.
pub fn parse_target_list(text: &str) -> Result<BTreeSet<String>, TargetListError> {
    let mut triples = BTreeSet::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !is_plausible_triple(line) {
            return Err(TargetListError::InvalidLine {
                number: index + 1,
                text: line.to_owned(),
            });
        }
        triples.insert(line.to_owned());
    }
    if triples.is_empty() {
        return Err(TargetListError::NoTargets);
    }
    Ok(triples)
}

/// Rejects anything that cannot be a triple, such as `error: ...` text
/// that ended up where a target list was expected.
fn is_plausible_triple(text: &str) -> bool {
    text.contains('-')
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// `config/targets.toml`: the targets tierwatch follows closely.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetSelection {
    /// Targets that get crate build checks.
    pub build: Vec<String>,
    /// Targets shown with their metadata only.
    pub metadata_only: Vec<String>,
}

/// How closely tierwatch follows a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tracking {
    /// Crates are build-checked for this target.
    Build,
    /// Only the target's metadata is shown.
    MetadataOnly,
}

/// The contents of `targets.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetCatalog {
    /// The nightly that supplied the metadata, such as `nightly-2026-12-09`.
    pub nightly: String,
    /// Stable toolchains that were asked for their target list, newest first.
    pub stable_toolchains: Vec<String>,
    /// Every target known to the nightly or to any stable toolchain, sorted
    /// by triple.
    pub targets: Vec<CatalogEntry>,
}

/// One target in the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEntry {
    /// Metadata from the pinned nightly; all `null` when the nightly does
    /// not know the target.
    // `flatten` puts these fields next to the ones below in JSON, rather
    // than in a nested object.
    #[serde(flatten)]
    pub info: TargetInfo,
    /// False for targets that only older toolchains know, such as targets
    /// that were renamed or removed since.
    pub in_pinned_nightly: bool,
    /// Stable toolchains whose rustc knows the target, newest first.
    pub known_by: Vec<String>,
    /// How closely tierwatch follows the target, or `null` if it does not.
    pub tracked: Option<Tracking>,
}

/// Everything that stops a catalog from being built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogError {
    problems: Vec<String>,
}

impl CatalogError {
    /// One sentence per problem found.
    #[must_use]
    pub fn problems(&self) -> &[String] {
        &self.problems
    }
}

impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "cannot build the target catalog: {}",
            self.problems.join("; ")
        )
    }
}

impl std::error::Error for CatalogError {}

/// Combines the nightly's metadata, the stable target lists and the target
/// selection into one catalog.
///
/// The catalog holds the union of all triples, so a target that was renamed
/// stays visible under its old name with the toolchains that knew it.
///
/// # Errors
///
/// Returns every problem at once if a toolchain appears twice in
/// `target_lists`, or if the selection names a target twice, names a target
/// the nightly does not know, or asks for build checks on a target that is
/// not tier 1 or 2.
pub fn build_catalog(
    nightly: &str,
    specs: Vec<TargetInfo>,
    target_lists: &[(RustVersion, BTreeSet<String>)],
    selection: &TargetSelection,
) -> Result<TargetCatalog, CatalogError> {
    let mut problems = Vec::new();
    let specs: BTreeMap<String, TargetInfo> = specs
        .into_iter()
        .map(|info| (info.triple.clone(), info))
        .collect();

    let mut lists: Vec<&(RustVersion, BTreeSet<String>)> = target_lists.iter().collect();
    lists.sort_unstable_by_key(|(version, _)| Reverse(*version));
    for pair in lists.windows(2) {
        if pair[0].0 == pair[1].0 {
            problems.push(format!("toolchain {} has two target lists", pair[0].0));
        }
    }

    let tracking = check_selection(selection, &specs, &mut problems);
    if !problems.is_empty() {
        return Err(CatalogError { problems });
    }

    let all_triples: BTreeSet<&str> = specs
        .keys()
        .map(String::as_str)
        .chain(
            lists
                .iter()
                .flat_map(|(_, list)| list.iter().map(String::as_str)),
        )
        .collect();

    let targets = all_triples
        .into_iter()
        .map(|triple| CatalogEntry {
            info: specs
                .get(triple)
                .cloned()
                .unwrap_or_else(|| TargetInfo::unknown(triple)),
            in_pinned_nightly: specs.contains_key(triple),
            known_by: lists
                .iter()
                .filter(|(_, list)| list.contains(triple))
                .map(|(version, _)| version.to_string())
                .collect(),
            tracked: tracking.get(triple).copied(),
        })
        .collect();

    Ok(TargetCatalog {
        nightly: nightly.to_owned(),
        stable_toolchains: lists
            .iter()
            .map(|(version, _)| version.to_string())
            .collect(),
        targets,
    })
}

/// Checks the selection against the nightly's targets, adding a sentence to
/// `problems` for each mistake, and returns how each named target is tracked.
fn check_selection<'a>(
    selection: &'a TargetSelection,
    specs: &BTreeMap<String, TargetInfo>,
    problems: &mut Vec<String>,
) -> BTreeMap<&'a str, Tracking> {
    let mut tracking = BTreeMap::new();
    let named = selection
        .build
        .iter()
        .map(|triple| (triple, Tracking::Build))
        .chain(
            selection
                .metadata_only
                .iter()
                .map(|triple| (triple, Tracking::MetadataOnly)),
        );
    for (triple, kind) in named {
        if tracking.insert(triple.as_str(), kind).is_some() {
            problems.push(format!(
                "`{triple}` is named more than once in the target selection"
            ));
            continue;
        }
        match specs.get(triple) {
            None => problems.push(format!("`{triple}` is not a target of the pinned nightly")),
            // Build checks rely on `rustup target add`, which only works where
            // rustup ships a prebuilt standard library: tiers 1 and 2.
            Some(info) if kind == Tracking::Build && !matches!(info.tier, Some(1 | 2)) => {
                problems.push(format!(
                    "`{triple}` cannot get build checks because it is not tier 1 or 2"
                ));
            }
            Some(_) => {}
        }
    }
    tracking
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPECS: &str = r#"{
        "thumbv7em-none-eabihf": {
            "arch": "arm",
            "llvm-target": "thumbv7em-none-eabihf",
            "metadata": {
                "description": "Bare ARMv7E-M, hardfloat",
                "host_tools": false,
                "standard_library_support": {"default": ["core"], "supported": ["core"]},
                "std": false,
                "tier": 2
            }
        },
        "aarch64-unknown-qnx": {
            "metadata": {
                "description": "ARM64 QNX SDP 8.0+",
                "host_tools": false,
                "std": true,
                "tier": 3
            }
        },
        "avr-none": {
            "metadata": {"description": null, "host_tools": null, "std": null, "tier": 3}
        },
        "x86_64-unknown-linux-gnu": {
            "metadata": {"description": "64-bit Linux", "host_tools": true, "std": true, "tier": 1}
        }
    }"#;

    fn version(text: &str) -> RustVersion {
        text.parse().unwrap()
    }

    fn list(triples: &[&str]) -> BTreeSet<String> {
        triples.iter().map(|t| (*t).to_owned()).collect()
    }

    fn selection(build: &[&str], metadata_only: &[&str]) -> TargetSelection {
        TargetSelection {
            build: build.iter().map(|t| (*t).to_owned()).collect(),
            metadata_only: metadata_only.iter().map(|t| (*t).to_owned()).collect(),
        }
    }

    fn sample_lists() -> Vec<(RustVersion, BTreeSet<String>)> {
        // Deliberately oldest first, to show the catalog sorts them.
        vec![
            (
                version("1.88"),
                list(&[
                    "aarch64-unknown-nto-qnx800",
                    "thumbv7em-none-eabihf",
                    "x86_64-unknown-linux-gnu",
                ]),
            ),
            (
                version("1.100"),
                list(&[
                    "aarch64-unknown-qnx",
                    "thumbv7em-none-eabihf",
                    "x86_64-unknown-linux-gnu",
                ]),
            ),
        ]
    }

    #[test]
    fn specs_are_read_from_metadata_and_sorted() {
        let targets = parse_target_specs(SPECS).unwrap();
        let triples: Vec<&str> = targets.iter().map(|t| t.triple.as_str()).collect();
        assert_eq!(
            triples,
            [
                "aarch64-unknown-qnx",
                "avr-none",
                "thumbv7em-none-eabihf",
                "x86_64-unknown-linux-gnu"
            ]
        );
        let thumb = &targets[2];
        assert_eq!(thumb.tier, Some(2));
        assert_eq!(thumb.std, Some(false));
        assert_eq!(thumb.host_tools, Some(false));
        assert_eq!(
            thumb.description.as_deref(),
            Some("Bare ARMv7E-M, hardfloat")
        );
        assert_eq!(
            thumb.standard_library_support,
            Some(LibrarySupport {
                default: vec!["core".into()],
                supported: vec!["core".into()],
            })
        );
    }

    #[test]
    fn null_and_missing_metadata_become_unknown() {
        let targets = parse_target_specs(SPECS).unwrap();
        let avr = &targets[1];
        assert_eq!(avr.tier, Some(3));
        assert_eq!(avr.description, None);
        assert_eq!(avr.std, None);
        assert_eq!(avr.standard_library_support, None);

        let targets = parse_target_specs(r#"{"foo-none": {"arch": "foo"}}"#).unwrap();
        assert_eq!(targets, [TargetInfo::unknown("foo-none")]);
    }

    #[test]
    fn bad_spec_json_is_rejected() {
        assert!(matches!(
            parse_target_specs("{}"),
            Err(SpecsError::NoTargets)
        ));
        assert!(matches!(parse_target_specs("[]"), Err(SpecsError::Json(_))));
        assert!(matches!(
            parse_target_specs(r#"{"x-none": {"metadata": {"tier": "two"}}}"#),
            Err(SpecsError::Json(_))
        ));
    }

    #[test]
    fn target_list_skips_blank_lines() {
        let triples = parse_target_list("x86_64-unknown-linux-gnu\n\navr-none\n").unwrap();
        assert_eq!(triples, list(&["avr-none", "x86_64-unknown-linux-gnu"]));
    }

    #[test]
    fn target_list_rejects_text_that_is_not_triples() {
        assert_eq!(
            parse_target_list("avr-none\nerror: toolchain '1.70' is not installed\n"),
            Err(TargetListError::InvalidLine {
                number: 2,
                text: "error: toolchain '1.70' is not installed".into(),
            })
        );
        assert_eq!(parse_target_list(" \n"), Err(TargetListError::NoTargets));
    }

    #[test]
    fn catalog_keeps_targets_only_older_toolchains_know() {
        let catalog = build_catalog(
            "nightly-2026-12-09",
            parse_target_specs(SPECS).unwrap(),
            &sample_lists(),
            &selection(&["thumbv7em-none-eabihf"], &["aarch64-unknown-qnx"]),
        )
        .unwrap();

        assert_eq!(catalog.stable_toolchains, ["1.100", "1.88"]);
        let triples: Vec<&str> = catalog
            .targets
            .iter()
            .map(|e| e.info.triple.as_str())
            .collect();
        assert_eq!(
            triples,
            [
                "aarch64-unknown-nto-qnx800",
                "aarch64-unknown-qnx",
                "avr-none",
                "thumbv7em-none-eabihf",
                "x86_64-unknown-linux-gnu"
            ]
        );

        let renamed = &catalog.targets[0];
        assert!(!renamed.in_pinned_nightly);
        assert_eq!(
            renamed.info,
            TargetInfo::unknown("aarch64-unknown-nto-qnx800")
        );
        assert_eq!(renamed.known_by, ["1.88"]);
        assert_eq!(renamed.tracked, None);

        let qnx = &catalog.targets[1];
        assert!(qnx.in_pinned_nightly);
        assert_eq!(qnx.known_by, ["1.100"]);
        assert_eq!(qnx.tracked, Some(Tracking::MetadataOnly));

        let avr = &catalog.targets[2];
        assert_eq!(avr.known_by, Vec::<String>::new());

        let thumb = &catalog.targets[3];
        assert_eq!(thumb.known_by, ["1.100", "1.88"]);
        assert_eq!(thumb.tracked, Some(Tracking::Build));
    }

    #[test]
    fn selection_mistakes_are_all_reported() {
        let error = build_catalog(
            "nightly-2026-12-09",
            parse_target_specs(SPECS).unwrap(),
            &sample_lists(),
            &selection(
                &["thumbv7em-none-eabihf", "avr-none", "thumbv7m-none-eabi"],
                &["thumbv7em-none-eabihf"],
            ),
        )
        .unwrap_err();
        assert_eq!(
            error.problems(),
            [
                "`avr-none` cannot get build checks because it is not tier 1 or 2",
                "`thumbv7m-none-eabi` is not a target of the pinned nightly",
                "`thumbv7em-none-eabihf` is named more than once in the target selection",
            ]
        );
    }

    #[test]
    fn a_toolchain_cannot_have_two_target_lists() {
        let mut lists = sample_lists();
        lists.push((version("1.88"), list(&["avr-none"])));
        let error = build_catalog(
            "nightly-2026-12-09",
            parse_target_specs(SPECS).unwrap(),
            &lists,
            &selection(&[], &[]),
        )
        .unwrap_err();
        assert_eq!(error.problems(), ["toolchain 1.88 has two target lists"]);
    }

    #[test]
    fn catalog_entry_json_is_flat() {
        let entry = CatalogEntry {
            info: TargetInfo {
                triple: "thumbv6m-none-eabi".into(),
                tier: Some(2),
                std: Some(false),
                host_tools: Some(false),
                description: Some("Bare ARMv6-M".into()),
                standard_library_support: Some(LibrarySupport {
                    default: vec!["core".into()],
                    supported: vec!["core".into()],
                }),
            },
            in_pinned_nightly: true,
            known_by: vec!["1.100".into()],
            tracked: Some(Tracking::MetadataOnly),
        };
        let json = serde_json::to_string(&entry).unwrap();
        assert_eq!(
            json,
            concat!(
                r#"{"triple":"thumbv6m-none-eabi","tier":2,"std":false,"host_tools":false,"#,
                r#""description":"Bare ARMv6-M","#,
                r#""standard_library_support":{"default":["core"],"supported":["core"]},"#,
                r#""in_pinned_nightly":true,"known_by":["1.100"],"tracked":"metadata-only"}"#
            )
        );
        let back: CatalogEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(back, entry);
    }
}
