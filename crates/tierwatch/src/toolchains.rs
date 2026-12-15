//! `tierwatch toolchains`: whether `config/toolchains.toml` lists the
//! stable toolchains that tierwatch's policy picks today.
//!
//! The policy is the newest stable release and every fourth release before
//! it. Rust ships every six weeks, so the list goes stale by itself; this
//! command says when and what to change it to.

use std::path::PathBuf;

use anyhow::Context;
use tierwatch_core::timestamp::{days_from_iso_date, iso_date_from_days};
use tierwatch_core::toolchain::{RustVersion, policy_toolchains};

use crate::probe::unix_now;
use crate::targets::load_toolchains;

/// Options for `tierwatch toolchains`.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ToolchainsArgs {
    /// Directory that holds toolchains.toml
    #[arg(long, value_name = "DIR", default_value = "config")]
    pub config: PathBuf,

    /// The day to check for, YYYY-MM-DD [default: today, in UTC]
    #[arg(long, value_name = "DATE")]
    pub date: Option<String>,

    /// Exit with status 3 if the configured list is not the policy's
    #[arg(long)]
    pub check: bool,
}

/// Exit status of `tierwatch toolchains --check` when the list is stale.
pub const EXIT_STALE: u8 = 3;

/// What `tierwatch toolchains` found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolchainsReport {
    /// What to print.
    pub text: String,
    /// True when the configured list differs from the policy's.
    pub stale: bool,
}

/// Compares the configured stable toolchains with the policy's for a day.
///
/// # Errors
///
/// Fails if `toolchains.toml` is missing or invalid, or if the date is not
/// a date on or after Rust 1.1.
pub fn run(args: &ToolchainsArgs) -> anyhow::Result<ToolchainsReport> {
    let path = args.config.join("toolchains.toml");
    let configured = load_toolchains(&path)?.stable;
    let day = match &args.date {
        Some(date) => days_from_iso_date(date)
            .with_context(|| format!("{date:?} is not a date written as YYYY-MM-DD"))?,
        None => unix_now()? / 86_400,
    };
    let newest = RustVersion::newest_stable_on(day)
        .context("no stable Rust had been released on that day")?;
    let wanted = policy_toolchains(newest, configured.len());
    Ok(report(
        &path.display().to_string(),
        day,
        &configured,
        &wanted,
    ))
}

fn report(
    path: &str,
    day: u64,
    configured: &[RustVersion],
    wanted: &[RustVersion],
) -> ToolchainsReport {
    let list = |versions: &[RustVersion]| {
        versions
            .iter()
            .map(|v| format!("\"{v}\""))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut text = format!(
        "On {date}, by the six-week release schedule, the newest stable Rust is {newest}.\n\
         {path} lists:\n    stable = [{configured}]\n\
         The policy picks:\n    stable = [{wanted}]\n",
        date = iso_date_from_days(day),
        newest = wanted.first().map_or_else(String::new, ToString::to_string),
        configured = list(configured),
        wanted = list(wanted),
    );
    let stale = configured != wanted;
    if stale {
        text.push_str(
            "The list is out of date. After changing it, refresh the saved rustc output as \
             tests/fixtures/README.md describes, so the tests keep using real compiler output.",
        );
    } else {
        text.push_str("The list is up to date.");
    }
    ToolchainsReport { text, stale }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn versions(list: &[&str]) -> Vec<RustVersion> {
        list.iter().map(|v| v.parse().unwrap()).collect()
    }

    #[test]
    fn an_up_to_date_list_is_said_so() {
        let current = versions(&["1.100", "1.96", "1.92", "1.88"]);
        let day = days_from_iso_date("2026-12-15").unwrap();
        let report = report("config/toolchains.toml", day, &current, &current);
        assert!(!report.stale);
        assert!(
            report.text.ends_with("The list is up to date."),
            "{}",
            report.text
        );
    }

    #[test]
    fn a_stale_list_gets_the_new_one() {
        let day = days_from_iso_date("2026-12-24").unwrap();
        let report = report(
            "config/toolchains.toml",
            day,
            &versions(&["1.100", "1.96", "1.92", "1.88"]),
            &versions(&["1.101", "1.97", "1.93", "1.89"]),
        );
        assert!(report.stale);
        assert!(report.text.starts_with(
            "On 2026-12-24, by the six-week release schedule, the newest stable Rust is 1.101.\n"
        ));
        assert!(report.text.contains(
            "The policy picks:\n    stable = [\"1.101\", \"1.97\", \"1.93\", \"1.89\"]\n"
        ));
    }
}
