//! `tierwatch probe`: one `cargo check` of one crate for one target and
//! toolchain.
//!
//! The steps, each a separate process:
//!
//! 1. Read the crate's sparse index file to pick the version and learn its
//!    declared `rust-version`.
//! 2. `rustup target add` the target's standard library for the toolchain.
//! 3. Write a probe crate that depends on exactly that version.
//! 4. `cargo +stable generate-lockfile`: the newest Cargo picks dependency
//!    versions, following the resolve mode.
//! 5. `cargo +<toolchain> check --locked --target <target>`.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use semver::Version;
use tierwatch_core::index::{CrateName, Release, find_release, newest_release, parse_index_file};
use tierwatch_core::probe::{
    PROBE_LIB_RS, ProbeSpec, TargetInstallFailure, TargetTriple, classify_check_failure,
    classify_lockfile_failure, classify_target_install,
};
use tierwatch_core::timestamp::rfc3339_utc;
use tierwatch_core::toolchain::RustVersion;
use tierwatch_core::{Outcome, ProbeResult, ResolveMode};

/// The toolchain whose Cargo writes the probe's lockfile. It must be Cargo
/// 1.84 or newer, the first that reads `incompatible-rust-versions`.
const LOCKFILE_TOOLCHAIN: &str = "stable";

/// Default limit for each Cargo step, in seconds.
pub(crate) const DEFAULT_TIMEOUT_SECONDS: u64 = 600;

/// Limit for fetching the index file, in seconds.
const INDEX_FETCH_TIMEOUT_SECONDS: &str = "60";

/// How often a running step is checked for having finished.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Environment variables that would change how the probe builds. They are
/// removed so a result depends only on the probe's own files.
const CLEARED_ENV: [&str; 7] = [
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_BUILD_TARGET",
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_TARGET_DIR",
    "RUSTUP_TOOLCHAIN",
    "RUST_BACKTRACE",
];

/// The resolve mode as a command-line value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ModeArg {
    /// Newest dependency versions, whatever Rust they need
    Latest,
    /// Dependency versions that declare support for the toolchain
    MsrvAware,
}

impl From<ModeArg> for ResolveMode {
    fn from(mode: ModeArg) -> Self {
        match mode {
            ModeArg::Latest => ResolveMode::Latest,
            ModeArg::MsrvAware => ResolveMode::MsrvAware,
        }
    }
}

/// Options for `tierwatch probe`.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
pub struct ProbeArgs {
    /// Crate to check, as named on crates.io
    #[arg(value_name = "CRATE")]
    pub crate_name: CrateName,

    /// Target triple to check for, such as thumbv7em-none-eabihf
    #[arg(long)]
    pub target: TargetTriple,

    /// Installed Rust toolchain to check with, such as 1.78
    #[arg(long, value_parser = parse_supported_toolchain)]
    pub toolchain: RustVersion,

    /// How Cargo picks dependency versions
    #[arg(long, value_enum, default_value = "msrv-aware")]
    pub mode: ModeArg,

    /// Exact crate version to check [default: newest release that is not
    /// yanked or a pre-release]
    #[arg(long, value_name = "VERSION")]
    pub crate_version: Option<Version>,

    /// Read the crate's sparse index file from FILE instead of crates.io
    #[arg(long, value_name = "FILE")]
    pub index_file: Option<PathBuf>,

    /// Stop each Cargo step after this many seconds
    #[arg(long, value_name = "SECONDS", default_value_t = DEFAULT_TIMEOUT_SECONDS,
          value_parser = clap::value_parser!(u64).range(1..))]
    pub timeout: u64,

    /// Also write the result to FILE
    #[arg(long, value_name = "FILE")]
    pub out: Option<PathBuf>,
}

/// Accepts a Rust version no older than the oldest supported toolchain.
pub(crate) fn parse_supported_toolchain(text: &str) -> Result<RustVersion, String> {
    let version: RustVersion = text.parse().map_err(|e| format!("{e}"))?;
    if version < RustVersion::OLDEST_SUPPORTED {
        return Err(format!(
            "{version} is older than the oldest supported toolchain, {}",
            RustVersion::OLDEST_SUPPORTED
        ));
    }
    Ok(version)
}

/// Runs one build check and returns the result as pretty-printed JSON.
///
/// A failed build is a result, not an error.
///
/// # Errors
///
/// Fails when no result can be recorded: the index cannot be read, the
/// version does not exist or is yanked, the toolchain is not installed, a
/// command cannot be started, or the output cannot be written.
pub fn run(args: &ProbeArgs) -> anyhow::Result<String> {
    let work_dir = WorkDir::create()?;
    let result = probe(args, work_dir.path());
    drop(work_dir);
    let json = result?;
    if let Some(out) = &args.out {
        fs::write(out, format!("{json}\n"))
            .with_context(|| format!("could not write {}", out.display()))?;
    }
    Ok(json)
}

fn probe(args: &ProbeArgs, work_dir: &Path) -> anyhow::Result<String> {
    let index_text = match &args.index_file {
        Some(path) => fs::read_to_string(path)
            .with_context(|| format!("could not read {}", path.display()))?,
        None => fetch_index(&args.crate_name, work_dir)?,
    };
    let releases = parse_index_file(&index_text)
        .with_context(|| format!("reading the index file of {}", args.crate_name))?;
    let release = pick_release(&releases, args.crate_version.as_ref(), &args.crate_name)?;

    let spec = ProbeSpec {
        crate_name: args.crate_name.clone(),
        crate_version: release.version.clone(),
        toolchain: args.toolchain,
        default_features: ProbeSpec::default_features_for(&args.target),
        target: args.target.clone(),
        mode: args.mode.into(),
    };
    let checked_at = rfc3339_utc(unix_now()?);
    let (outcome, duration) = check(&spec, work_dir, Duration::from_secs(args.timeout))?;

    let result = ProbeResult {
        crate_name: spec.crate_name.to_string(),
        crate_version: spec.crate_version.to_string(),
        declared_rust_version: release.rust_version.clone(),
        toolchain: spec.toolchain.to_string(),
        target: spec.target.to_string(),
        mode: spec.mode,
        default_features: spec.default_features,
        outcome,
        duration_ms: duration_ms(duration),
        checked_at,
    };
    serde_json::to_string_pretty(&result).context("serializing the result")
}

/// The requested version, or the newest release.
fn pick_release<'a>(
    releases: &'a [Release],
    requested: Option<&Version>,
    crate_name: &CrateName,
) -> anyhow::Result<&'a Release> {
    match requested {
        None => newest_release(releases).with_context(|| {
            format!("{crate_name} has no release that is not yanked or a pre-release")
        }),
        Some(version) => match find_release(releases, version) {
            None => bail!("{crate_name} {version} is not on crates.io"),
            Some(release) if release.yanked => {
                bail!("{crate_name} {version} is yanked, so Cargo will not pick it")
            }
            Some(release) => Ok(release),
        },
    }
}

/// Downloads the crate's sparse index file with curl.
///
/// curl is on every CI runner and honours the usual proxy and certificate
/// settings, which keeps an HTTP stack out of the dependencies.
pub(crate) fn fetch_index(crate_name: &CrateName, work_dir: &Path) -> anyhow::Result<String> {
    let url = crate_name.index_url();
    let file = work_dir.join("index.txt");
    match curl_get(&url, &file)?.as_str() {
        "200" => fs::read_to_string(&file)
            .with_context(|| format!("could not read the index file fetched from {url}")),
        "404" => bail!("{crate_name} is not on crates.io ({url} returned 404)"),
        code => bail!("could not fetch {url}: HTTP status {code}"),
    }
}

/// Downloads `url` into `file` with curl and returns the HTTP status code,
/// such as `200`. Fails only if curl cannot run or reach the server.
pub(crate) fn curl_get(url: &str, file: &Path) -> anyhow::Result<String> {
    let output = Command::new("curl")
        .args(["--silent", "--show-error", "--location"])
        .args(["--max-time", INDEX_FETCH_TIMEOUT_SECONDS])
        // curl retries only errors that are likely to pass, such as a
        // timeout or an HTTP 5xx, never a 404.
        .args(["--retry", "2"])
        .args(["--write-out", "%{http_code}", "--output"])
        .arg(file)
        .arg(url)
        .output()
        .with_context(|| format!("could not start curl to fetch {url}; is curl installed?"))?;
    if !output.status.success() {
        bail!(
            "could not fetch {url}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Steps 2 to 5. Returns the outcome and how long `cargo check` ran.
fn check(
    spec: &ProbeSpec,
    work_dir: &Path,
    timeout: Duration,
) -> anyhow::Result<(Outcome, Duration)> {
    let toolchain = spec.toolchain.to_string();
    if let Some(outcome) = install_target(&toolchain, &spec.target, work_dir, timeout)? {
        return Ok((outcome, Duration::ZERO));
    }

    let crate_dir = work_dir.join("probe");
    write_probe_crate(spec, &crate_dir)?;
    if let Some(outcome) = generate_lockfile(&crate_dir, timeout)? {
        return Ok((outcome, Duration::ZERO));
    }
    cargo_check(&crate_dir, &toolchain, &spec.target, None, timeout)
}

/// Step 2: `rustup target add` for the toolchain.
///
/// Returns `None` when the target's standard library is installed, or the
/// outcome to record when it cannot be.
///
/// # Errors
///
/// Fails when the toolchain is not installed or rustup cannot be started,
/// because then no check on this toolchain can give a result.
pub(crate) fn install_target(
    toolchain: &str,
    target: &TargetTriple,
    work_dir: &Path,
    timeout: Duration,
) -> anyhow::Result<Option<Outcome>> {
    let mut add_target = Command::new("rustup");
    add_target.args(["target", "add", "--toolchain", toolchain, target.as_str()]);
    match run_step(add_target, work_dir, "rustup-target-add", timeout)? {
        Step::Succeeded => Ok(None),
        Step::TimedOut => Ok(Some(timeout_outcome(timeout))),
        Step::Failed(stderr) => match classify_target_install(&stderr) {
            TargetInstallFailure::ToolchainMissing => bail!(
                "Rust {toolchain} is not installed; install it with \
                 `rustup toolchain install {toolchain} --profile minimal`"
            ),
            TargetInstallFailure::Outcome(outcome) => Ok(Some(outcome)),
        },
    }
}

/// Step 4: the newest Cargo writes the probe crate's lockfile.
///
/// Returns `None` on success, or the outcome to record when Cargo finds no
/// set of versions or the step fails.
pub(crate) fn generate_lockfile(
    crate_dir: &Path,
    timeout: Duration,
) -> anyhow::Result<Option<Outcome>> {
    let mut lockfile = Command::new("cargo");
    lockfile.arg(format!("+{LOCKFILE_TOOLCHAIN}"));
    lockfile.arg("generate-lockfile");
    Ok(
        match run_step(lockfile, crate_dir, "generate-lockfile", timeout)? {
            Step::Succeeded => None,
            Step::TimedOut => Some(timeout_outcome(timeout)),
            Step::Failed(stderr) => Some(classify_lockfile_failure(&stderr)),
        },
    )
}

/// Step 5: `cargo check` with the toolchain under test. Returns the outcome
/// and how long the check ran.
///
/// `target_dir` lets several checks share build output, so a dependency
/// that many crates use is checked once per job instead of once per crate.
pub(crate) fn cargo_check(
    crate_dir: &Path,
    toolchain: &str,
    target: &TargetTriple,
    target_dir: Option<&Path>,
    timeout: Duration,
) -> anyhow::Result<(Outcome, Duration)> {
    let mut cargo_check = Command::new("cargo");
    cargo_check
        .arg(format!("+{toolchain}"))
        .args(["check", "--locked", "--target", target.as_str()])
        // The declared rust-version is recorded separately; the question
        // here is whether the code really compiles.
        .arg("--ignore-rust-version");
    if let Some(dir) = target_dir {
        cargo_check.arg("--target-dir").arg(dir);
    }
    let started = Instant::now();
    let step = run_step(cargo_check, crate_dir, "cargo-check", timeout)?;
    let duration = started.elapsed();
    let outcome = match step {
        Step::Succeeded => Outcome::Pass,
        Step::Failed(stderr) => classify_check_failure(&stderr),
        Step::TimedOut => timeout_outcome(timeout),
    };
    Ok((outcome, duration))
}

fn timeout_outcome(timeout: Duration) -> Outcome {
    Outcome::Timeout {
        seconds: timeout.as_secs(),
    }
}

pub(crate) fn write_probe_crate(spec: &ProbeSpec, dir: &Path) -> anyhow::Result<()> {
    let write = |relative: &str, contents: &str| -> anyhow::Result<()> {
        let path = dir.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("could not create {}", parent.display()))?;
        }
        fs::write(&path, contents).with_context(|| format!("could not write {}", path.display()))
    };
    write("Cargo.toml", &spec.manifest())?;
    write(".cargo/config.toml", &spec.cargo_config())?;
    write("src/lib.rs", PROBE_LIB_RS)
}

/// How one step ended.
#[derive(Debug)]
enum Step {
    Succeeded,
    /// The step failed; this is what it printed to stderr.
    Failed(String),
    TimedOut,
}

/// Runs a command in `dir` with a cleaned environment and a time limit.
///
/// stderr goes to a log file rather than a pipe, so a chatty build can never
/// fill a pipe buffer and stall while this loop waits.
fn run_step(
    mut command: Command,
    dir: &Path,
    name: &str,
    timeout: Duration,
) -> anyhow::Result<Step> {
    let log_path = dir.join(format!("{name}.stderr.log"));
    let log = File::create(&log_path)
        .with_context(|| format!("could not create {}", log_path.display()))?;
    for variable in CLEARED_ENV {
        command.env_remove(variable);
    }
    command
        .current_dir(dir)
        .env("CARGO_TERM_COLOR", "never")
        // A missing toolchain must be reported, not silently installed.
        .env("RUSTUP_AUTO_INSTALL", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);

    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .spawn()
        .with_context(|| format!("could not start `{program}` for the {name} step"))?;

    let deadline = Instant::now() + timeout;
    let status: ExitStatus = loop {
        if let Some(status) = child
            .try_wait()
            .with_context(|| format!("waiting for the {name} step"))?
        {
            break status;
        }
        if Instant::now() >= deadline {
            // Stops Cargo itself. A rustc it started may run on briefly; the
            // work directory is deleted afterwards either way.
            child
                .kill()
                .with_context(|| format!("stopping the {name} step after its time limit"))?;
            child
                .wait()
                .with_context(|| format!("waiting for the stopped {name} step"))?;
            return Ok(Step::TimedOut);
        }
        thread::sleep(POLL_INTERVAL);
    };

    if status.success() {
        Ok(Step::Succeeded)
    } else {
        let stderr = fs::read(&log_path)
            .with_context(|| format!("could not read {}", log_path.display()))?;
        Ok(Step::Failed(String::from_utf8_lossy(&stderr).into_owned()))
    }
}

/// A duration in whole milliseconds, as results record it.
pub(crate) fn duration_ms(duration: Duration) -> u64 {
    // Saturates after 584 million years.
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

pub(crate) fn unix_now() -> anyhow::Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("the system clock is set before 1970")?
        .as_secs())
}

/// A fresh temporary directory, deleted when dropped.
pub(crate) struct WorkDir(PathBuf);

impl WorkDir {
    pub(crate) fn create() -> anyhow::Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let path =
            std::env::temp_dir().join(format!("tierwatch-probe-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path)
            .with_context(|| format!("could not create {}", path.display()))?;
        Ok(WorkDir(path))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!(
                "tierwatch: warning: could not delete {}: {error}",
                self.0.display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn releases() -> Vec<Release> {
        parse_index_file(concat!(
            r#"{"vers":"0.8.0"}"#,
            "\n",
            r#"{"vers":"0.9.0","yanked":true}"#,
            "\n",
            r#"{"vers":"0.9.4","rust_version":"1.88"}"#,
        ))
        .unwrap()
    }

    #[test]
    fn toolchains_older_than_the_floor_are_refused() {
        assert_eq!(
            parse_supported_toolchain("1.78").unwrap().to_string(),
            "1.78"
        );
        let error = parse_supported_toolchain("1.77").unwrap_err();
        assert!(error.contains("older than the oldest supported"), "{error}");
        assert!(parse_supported_toolchain("stable").is_err());
    }

    #[test]
    fn newest_release_is_the_default() {
        let releases = releases();
        let name: CrateName = "heapless".parse().unwrap();
        let release = pick_release(&releases, None, &name).unwrap();
        assert_eq!(release.version, Version::new(0, 9, 4));
        assert_eq!(release.rust_version.as_deref(), Some("1.88"));
    }

    #[test]
    fn requested_versions_must_exist_and_not_be_yanked() {
        let releases = releases();
        let name: CrateName = "heapless".parse().unwrap();
        let found = pick_release(&releases, Some(&Version::new(0, 8, 0)), &name).unwrap();
        assert_eq!(found.version, Version::new(0, 8, 0));

        let error = pick_release(&releases, Some(&Version::new(0, 9, 0)), &name).unwrap_err();
        assert!(error.to_string().contains("is yanked"), "{error}");

        let error = pick_release(&releases, Some(&Version::new(1, 0, 0)), &name).unwrap_err();
        assert!(error.to_string().contains("is not on crates.io"), "{error}");
    }

    #[test]
    fn modes_map_to_the_core_type() {
        assert_eq!(ResolveMode::from(ModeArg::Latest), ResolveMode::Latest);
        assert_eq!(
            ResolveMode::from(ModeArg::MsrvAware),
            ResolveMode::MsrvAware
        );
    }

    #[test]
    fn work_dirs_are_deleted_on_drop() {
        let dir = WorkDir::create().unwrap();
        let path = dir.path().to_owned();
        fs::write(path.join("file"), "x").unwrap();
        drop(dir);
        assert!(!path.exists());
    }
}
