# tierwatch

[![CI](https://github.com/romunac/tierwatch/actions/workflows/ci.yml/badge.svg)](https://github.com/romunac/tierwatch/actions/workflows/ci.yml)
[![Weekly matrix](https://github.com/romunac/tierwatch/actions/workflows/refresh.yml/badge.svg)](https://github.com/romunac/tierwatch/actions/workflows/refresh.yml)

tierwatch tracks two things for anyone who pins a Rust compiler for months:

1. **Does my target work?** Which targets exist, their support tier, and whether the
   standard library ships for them on a given toolchain.
2. **Do the crates I need still build on my compiler?** A weekly `cargo check` of popular
   `no_std` crates on embedded and Linux targets, on the current stable Rust and on
   releases from about 6, 12 and 18 months earlier.

Each crate is checked twice: once with the newest dependency versions, and once with
Cargo's Rust-version-aware resolver (`incompatible-rust-versions = "fallback"`). The
difference shows whether an old-compiler build failure can be fixed by configuration
alone, or whether you really have to downgrade.

**Results: <https://romunac.github.io/tierwatch/>**, refreshed every Monday.

> **Status: early, and in use.** The weekly run, the site, the raw JSON and the
> `tierwatch lockfile` check all work today. The JSON format and the command-line options
> may still change before version 1.0. See [Roadmap](#roadmap).

## Quick start: check your own project

Install the command-line tool (Rust 1.85 or newer), then run it in your project's
directory with the compiler you pin and the targets you build for:

```sh
cargo install --git https://github.com/romunac/tierwatch --locked tierwatch
tierwatch lockfile --toolchain 1.88 --target thumbv7em-none-eabihf
```

It reads the newest weekly results from the site and says, for each crate in your
`Cargo.lock` that tierwatch checks, whether it builds on your compiler and targets and
which release to try if it does not. Without `--toolchain`, it uses the channel in your
`rust-toolchain.toml`, or else the `rust-version` in your `Cargo.toml`. The compiler must
be one of those the weekly run checks; the
[front page](https://romunac.github.io/tierwatch/#toolchains) lists them, and tierwatch
names the nearest one if yours is not among them.

To stop a CI job when a locked crate is known to fail, add `--deny-failures`. In GitHub
Actions:

```yaml
- name: Check pinned crates against tierwatch
  run: |
    cargo install --git https://github.com/romunac/tierwatch --locked tierwatch
    tierwatch lockfile --toolchain 1.88 --target thumbv7em-none-eabihf --deny-failures
```

The step fails with exit status 2 when a crate at exactly the locked version fails on
one of the targets. More in [Checking your own project](#checking-your-own-project).

## First results

The first full run, on 11 December 2026, checked 50 crates on 11 targets with Rust 1.100,
1.96, 1.92 and 1.88: 4,278 of 4,400 checks passed. A second run on 12 December gave the
same results.

- **45 of the 50 crates build on every target with every one of the four compilers.**
- **Two targets lack atomic compare-and-swap.** `bytes` and `prost` (which depends on
  `bytes`) fail on `thumbv6m-none-eabi` and `riscv32imc-unknown-none-elf` with every
  compiler, because they call atomic methods those targets do not have.
- **Two crates need a newer compiler than 1.92.** The newest `lock_api` (0.5.0) declares
  Rust 1.95 and `fixed` (1.31.0) declares 1.93; both fail on 1.92 and 1.88, as their
  declared `rust-version` says they will.
- **One crate declares a newer compiler than most targets need.**
  `aes` 0.9.4 declares Rust 1.89, yet builds on 1.88 on 10 of the 11 targets; only
  x86_64 Linux fails, where it uses the `vaes` target feature that 1.88 has not
  stabilised.
- **Cargo's Rust-version-aware resolver changed no result.** Every failure happens in the
  same place with the newest dependencies and with `fallback`, so none of them can be
  fixed by resolver configuration alone.

The full grid, with the first error and its likely cause for each failure, is on
<https://romunac.github.io/tierwatch/>.

## Why

Teams in automotive, aerospace, defence and embedded work often pin one compiler version
for a long time. The Rust blog post
[What does it take to ship Rust in safety-critical?](https://blog.rust-lang.org/2026/01/14/what-does-it-take-to-ship-rust-in-safety-critical/)
(January 2026) asked for a short, target-focused readiness checklist and described
engineers downgrading crates after pinning a toolchain. Today that information is
spread across several places:

| Source | Covers | Leaves out |
| --- | --- | --- |
| [rustc platform support](https://doc.rust-lang.org/rustc/platform-support.html) | Every target, tier, std, host tools | History, crate builds |
| [rustup components history](https://rust-lang.github.io/rustup-components-history/) | rust-std per target, per nightly | Stable toolchains, crates |
| [lib.rs compatibility](https://lib.rs/) | One crate against many rustc versions | Per-target results |
| [cargo-msrv](https://github.com/foresterre/cargo-msrv) | The MSRV of your own crate | Other people's crates, targets |

tierwatch puts per-target facts and per-crate builds on pinned compilers in one place,
and links to these sources rather than replacing them.

## Scope of version 1

- **11 targets with build checks:** bare-metal Arm Cortex-M (`thumbv6m`, `thumbv7m`,
  `thumbv7em`, `thumbv8m.main`), RISC-V (`riscv32imc`, `riscv32imac`),
  `armv7r-none-eabihf`, `aarch64-unknown-none`, and Linux on x86_64, aarch64 and armv7.
  The two QNX 8.0 targets are tracked as metadata only. The list is in
  [`config/targets.toml`](config/targets.toml).
- **4 toolchains:** current stable and the stable releases from about 6, 12 and 18 months
  earlier, never older than 1.78.
- **50 hand-picked crates** that support `no_std`, such as heapless, serde, libm,
  bitflags, embedded-hal and critical-section. The list and the reasons for it are in
  [`config/crates.toml`](config/crates.toml).
- **Output:** a static site on GitHub Pages and the raw JSON, refreshed weekly.

Not in version 1: tier 3 targets (they need nightly and `-Zbuild-std`), linking or running
tests, and feature combinations beyond "default features" on Linux and
`default-features = false` on bare metal.

## How it works

Each step reads and writes plain files, so you can run any one of them on your machine
with the same command CI uses.

| Step | Command | Does |
| --- | --- | --- |
| 1 | `tierwatch targets` | Reads rustc's target metadata and writes `targets.json` |
| 2 | `tierwatch versions` | Pins the crate versions for one weekly run in `versions.json` |
| 3 | `tierwatch matrix` | Checks every pinned crate on one toolchain for every build target |
| 4 | `tierwatch merge` | Combines the job files into one dated results file |
| 5 | `tierwatch site` | Renders the static site |

`tierwatch probe` runs a single build check, the same check that `matrix` runs thousands
of times, for when you want to try one crate yourself. `tierwatch lockfile` reads the published
results for your own project; see [Checking your own project](#checking-your-own-project).

### The target catalog

`tierwatch targets` reads two things from rustc itself, so nothing is scraped:

- every target's tier, `std` and host-tools status from one pinned nightly
  (`rustc -Z unstable-options --print all-target-specs-json`), and
- which targets each stable toolchain knows (`rustc --print target-list`).

It writes `targets.json` with every target that either source knows, sorted by triple.
A target that was renamed stays under its old name with the toolchains that knew it: the
QNX 8.0 targets were `aarch64-unknown-nto-qnx800` up to Rust 1.96 and are
`aarch64-unknown-qnx` from 1.100 on. One entry looks like this:

```json
{
  "triple": "thumbv7em-none-eabihf",
  "tier": 2,
  "std": false,
  "host_tools": false,
  "description": "Bare ARMv7E-M, hardfloat",
  "standard_library_support": { "default": ["core"], "supported": ["core"] },
  "in_pinned_nightly": true,
  "known_by": ["1.100", "1.96", "1.92", "1.88"],
  "tracked": "build"
}
```

A `null` field means rustc gave no value. `tracked` is `build` for targets that get crate
build checks, `metadata-only` for targets shown for their metadata, and `null` for the rest.
The toolchains and tracked targets live in `config/toolchains.toml` and
`config/targets.toml`.

### One build check

`tierwatch probe` checks one crate for one target on one toolchain:

```sh
tierwatch probe heapless --target thumbv7em-none-eabihf --toolchain 1.78 --mode msrv-aware
```

It runs these steps in a fresh temporary directory, which it deletes afterwards:

1. Reads the crate's file in the crates.io sparse index to pick the newest release that is
   not yanked or a pre-release (or the one given with `--crate-version`) and its declared
   `rust-version`.
2. Runs `rustup target add` for the toolchain, so the target's standard library is there.
3. Writes a probe crate that depends on exactly that version, with `rust-version` set to
   the toolchain and Cargo's `incompatible-rust-versions` set by `--mode`: `allow` for
   `latest`, `fallback` for `msrv-aware`. Default features are off on bare-metal targets
   (`-none` in the triple) and on elsewhere.
4. Runs `cargo +stable generate-lockfile`, so the newest Cargo picks the dependency
   versions.
5. Runs `cargo +<toolchain> check --locked --target <target> --ignore-rust-version`.

`--ignore-rust-version` makes the old toolchain try the build even when the crate
declares a newer `rust-version`. The result then says whether the code really compiles,
and `declared_rust_version` shows what the crate promises. Each Cargo step stops after
`--timeout` seconds (600 by default). The toolchain must already be installed; tierwatch
never installs one.

The result goes to stdout, and also to a file with `--out`. A failed build is a result
and exits with 0; exit code 1 means no result could be recorded, for example because the
toolchain is missing or the crate version does not exist.

### Build check results

Every build check result is a JSON object like this one:

```json
{
  "crate_name": "heapless",
  "crate_version": "0.8.0",
  "declared_rust_version": null,
  "toolchain": "1.78",
  "target": "thumbv7em-none-eabihf",
  "mode": "msrv-aware",
  "default_features": false,
  "outcome": { "status": "pass" },
  "duration_ms": 4210,
  "checked_at": "2026-12-10T22:00:00Z"
}
```

`outcome.status` is one of these:

| Status | Means | Extra field |
| --- | --- | --- |
| `pass` | `cargo check` succeeded | |
| `compile-error` | rustc failed, or the old Cargo cannot read a crate's manifest | `first_error` |
| `resolve-error` | Cargo found no set of dependency versions that fit | `message` |
| `target-unavailable` | rustup has no standard library for this target and toolchain | |
| `timeout` | a step ran past the limit | `seconds` |
| `infra-error` | network, disk or another runner problem | `message` |

Only `compile-error` and `resolve-error` count against a crate; the others are about the
target, the toolchain or the CI runner.

### The weekly matrix

[`.github/workflows/refresh.yml`](.github/workflows/refresh.yml) runs every Monday at
04:17 UTC, and by hand from the Actions tab. It checks 50 crates × 11 build targets ×
4 toolchains × 2 resolve modes, 4,400 checks, in four stages:

1. **`tierwatch versions`** reads each crate's crates.io index file once and pins its
   newest release in `versions.json`. Every later job checks exactly these versions, so a
   release published during the run cannot split the results. When a release declares a
   `rust-version` newer than some of the toolchains, it also records, for each of them, the
   newest release that declares support for it, so the site can say which release a team
   pinned on that compiler can try first. tierwatch does not check those older releases.
2. **`tierwatch matrix`**, one job per toolchain, checks every pinned crate on every build
   target in both modes and writes one job file. It does the same steps as `probe`, but
   installs each target's standard library once, writes one lockfile per crate and mode
   for all targets (Cargo resolves without looking at the target), and shares one build
   directory, so a dependency that many crates use is checked once per target. A step
   that ends in an `infra-error`, such as a network hiccup, is tried once more after ten
   seconds. The job file is rewritten after each crate, so a job that runs out of time
   still hands over what it finished.
3. **`tierwatch merge`** checks the job files against the plan and writes
   `results/<YYYY-MM-DD>.json`. It refuses results for a crate version other than the
   pinned one, results outside the plan and duplicates; checks with no result, for
   example because a job failed, are listed under `missing` rather than holding back the
   week. The workflow commits the file to the `data` branch, which holds results only and
   shares no history with `main`, and also keeps it as a workflow artifact for 90 days.
4. **`tierwatch targets`** and **`tierwatch site`** build the target catalog and render
   the site from the new results file, and the `deploy` job publishes it to GitHub Pages.

The results file is one line of JSON. Laid out for reading, this is the file from a local
run of the Rust 1.88 job only, so the other three toolchains are missing:

```json
{
  "format": 1,
  "date": "2026-12-11",
  "versions_picked_at": "2026-12-11T16:25:50Z",
  "toolchains": ["1.100", "1.96", "1.92", "1.88"],
  "targets": ["thumbv6m-none-eabi", "..."],
  "crates": [
    { "name": "embedded-hal", "version": "1.0.0", "declared_rust_version": "1.60", "group": "Embedded interfaces" },
    {
      "name": "lock_api", "version": "0.5.0", "declared_rust_version": "1.95", "group": "Concurrency and async",
      "releases_for_older_toolchains": [
        { "toolchain": "1.92", "version": "0.4.14", "declared_rust_version": "1.71.0" },
        { "toolchain": "1.88", "version": "0.4.14", "declared_rust_version": "1.71.0" }
      ]
    }
  ],
  "expected_checks": 4400,
  "summary": { "pass": 1046, "compile-error": 54, "missing": 3300 },
  "missing": [ { "crate_name": "embedded-hal", "toolchain": "1.100", "target": "thumbv6m-none-eabi", "mode": "latest" } ],
  "results": [ { "crate_name": "embedded-hal", "...": "one build check result each" } ]
}
```

`releases_for_older_toolchains` appears only on crates whose checked release declares a
`rust-version` newer than some toolchains; its `version` is `null` when no release
declares support. Files from before 14 December 2026 never have it. `format` changes
whenever a change could break a reader. `results` is sorted by crate,
target, toolchain and mode, in the order of the lists above it.

**Run time and cost.** One job per toolchain, rather than one per target and toolchain
pair, keeps the run small: 44 jobs would each repeat the setup and the shared dependency
builds. On GitHub's runners each of the four jobs takes about 7 to 9 minutes, and the
jobs run side by side. Standard runners are free for public repositories; a fork kept
private uses about 40 runner minutes a week of its plan's included minutes. Each job's
check step stops after 130 minutes, so a run that goes wrong cannot use up a month.

### The site

`tierwatch site` renders one results file and `targets.json` as plain HTML, with no
JavaScript and no template engine: the pages are built in Rust in
[`tierwatch-core/src/site.rs`](crates/tierwatch-core/src/site.rs), with one style sheet.

- **The front page** opens with what changed since the previous run, then has one row
  per tracked target: its tier, standard library and host tools, and for each toolchain
  how many of the 50 crates build. The QNX targets follow with their metadata only.
- **One page per build target** opens with the crates that fail there, grouped by likely
  cause, then has a crate × toolchain grid, grouped as in
  `config/crates.toml`, an "Oldest passing" column, and for every cell that is not a
  plain build the first compiler error and its likely cause.
- **One page per compiler** is for projects pinned on it: when it came out, how many
  crates build on each target, every crate that fails with its targets, likely cause and
  the release to try, how many weekly runs in a row it has failed, and the crates that
  build only once Cargo's MSRV-aware resolver is on. Release dates follow Rust's six-week schedule, so no network is needed. When a newer
  stable Rust is out than any checked compiler, the front page says so and
  `tierwatch site` prints a warning, as a reminder to move `config/toolchains.toml`
  forward.
- **The crate list and one page per crate** answer the other question: on which targets
  and compilers does this crate build. Failing cells link to their error, and a list says
  how many weekly runs in a row it has failed with each compiler. When the checked
  release declares a `rust-version` newer than some compilers, the crate page names the
  newest release that declares support for each of them, such as `lock_api` 0.4.14 for
  Rust 1.92 and 1.88, and the failure details point to it.
- **The history page** has one row per weekly run, newest first: how many checks passed,
  how many crates build on every target with each compiler, and which crates fail
  somewhere. `data/history.json` has the same numbers. It is built from every results
  file on the `data` branch; a file that cannot be read is left out with a warning.
- **Link previews and a sitemap:** every page carries Open Graph tags, so a shared link
  shows the page's title and a description. With `--base-url`, `tierwatch site` also
  writes `sitemap.xml`; the weekly workflow passes the repository's Pages address.
- **`data/`** holds the results file and `targets.json` exactly as the run wrote them,
  and `latest.json`, a copy of the newest results file at an address that never changes:
  <https://romunac.github.io/tierwatch/data/latest.json>.

**Changes since the previous run.** Given a directory, `tierwatch site` compares the
newest results file with the one before it (or with the file named by `--previous`) and
lists every crate and toolchain that went from building to failing or back, and the
crates checked at a new release. Only cells with a definite verdict in both runs count,
so a timeout never looks like a regression. The weekly workflow renders from the `data`
branch, which holds every earlier results file.

**Likely causes.** Each failure is matched against a few common patterns, by
[`tierwatch-core/src/diagnose.rs`](crates/tierwatch-core/src/diagnose.rs), and the site
says in plain words what the error most likely means:

| Pattern in the first error | Likely cause |
| --- | --- |
| A missing atomic method such as `fetch_add`, or a missing `AtomicU64` or `alloc::sync` | The target has no atomic compare-and-swap |
| `E0658`, `E0554` or "is currently unstable" | A feature this compiler has not stabilised yet |
| `failed to parse manifest` | The old Cargo cannot read a `Cargo.toml` in the build |
| A `resolve-error` result | No dependency versions fit |

When a crate fails in both modes and declares a `rust-version` newer than the toolchain,
the site says the failure is expected. Otherwise it says whether the crate builds on the
other targets with the same compiler, which separates target trouble from compiler
trouble. The raw error is always shown next to the hint.

Each cell combines the two resolve modes into one verdict:

| Cell | Means |
| --- | --- |
| Builds | Passes with the newest dependencies and with the MSRV-aware resolver |
| Builds with MSRV-aware resolver | Fails with the newest dependencies, passes with `fallback`: a configuration fix |
| Builds with newest dependencies only | Passes with the newest dependencies, fails with `fallback` |
| Fails | Fails in both modes (`compile-error` or `resolve-error`) |
| No standard library | `target-unavailable` |
| Inconclusive | A `timeout`, an `infra-error`, or a mode with no result |
| Not run | No result in either mode |

"Oldest passing" walks back from the newest toolchain and stops at the first failure;
toolchains without a definite verdict are skipped. Every cell shows a word and a symbol,
so colour is never the only signal, and wide tables scroll inside their own box.

The `deploy` job needs Pages turned on once, under **Settings → Pages → Build and
deployment → Source: GitHub Actions**; until then it fails while the results are still
saved. GitHub Free publishes Pages from public repositories only; from a private
repository it needs a paid plan such as GitHub Pro, and the site is public either way.

### Checking your own project

`tierwatch lockfile` reads your project's `Cargo.lock` and says what the newest weekly
results say about the crates in it that tierwatch checks, for the compiler you are pinned
on and, if you name them, your targets. Leave out `--toolchain` and it reads the channel
from `rust-toolchain.toml` (or `rust-toolchain`) next to the lockfile, or else the
`rust-version` in `Cargo.toml`, and says which it used. Leave out `--target` and it uses
the `targets` that `rust-toolchain.toml` lists, if any; otherwise it reports on every
target tierwatch checks:

```sh
cargo install --git https://github.com/romunac/tierwatch --locked tierwatch
tierwatch lockfile --toolchain 1.88 --target thumbv7em-none-eabihf
```

```text
Weekly run of 2026-12-12, Rust 1.88, 1 target: 2 of the 38 crates.io packages in the lockfile are among the 50 crates tierwatch checks.

heapless 0.8.0: tierwatch checked 0.9.4 (declares Rust 1.88), which builds on thumbv7em-none-eabihf.

lock_api 0.4.14: tierwatch checked 0.5.0 (declares Rust 1.95), which fails on thumbv7em-none-eabihf.
  The newest release that declares support for Rust 1.88 is 0.4.14, the one you have; tierwatch has not checked it.
```

It reads <https://romunac.github.io/tierwatch/data/latest.json> with curl, or a results
file given with `--results`, and warns when those results are more than two weeks old.
With `--deny-failures` it exits with status 2 when a crate
at exactly the locked version fails on one of the targets, so a CI job can stop on it. With
`--json` it prints the same report as JSON for other tools. Only packages from crates.io count, and they are matched by
name: tierwatch checks the newest release of each crate, so the line says when your
version is a different one. When the release that declares support for your compiler is not the one you have,
the report adds the `cargo update --precise` command that switches to it.

### Keeping the compilers current

Rust ships a stable release every six weeks, so the list in `config/toolchains.toml`
goes stale. `tierwatch toolchains` says what the list should be today, the newest stable
release and every fourth one before it, and `--check` exits with status 3 when the list
differs:

```sh
tierwatch toolchains --date 2026-12-24 --check
```

The weekly run makes the same check and shows a warning on its page in the Actions tab
when the list is out of date, without stopping the run.

After changing the list, refresh the saved rustc output as `tests/fixtures/README.md`
describes.

## Repository layout

```text
tierwatch/
├── Cargo.toml              # workspace
├── config/
│   ├── toolchains.toml     # pinned nightly and the stable toolchains
│   ├── targets.toml        # targets that get build checks or metadata only
│   └── crates.toml         # the 50 crates that get build checks
├── crates/
│   ├── tierwatch-core/     # data types and pure logic, no I/O; site.rs + site.css render the pages
│   └── tierwatch/          # command-line tool: processes, HTTP, files
├── tests/fixtures/         # saved rustc output, the catalog it produces, a saved index file
└── .github/
    ├── workflows/ci.yml    # fmt, clippy, rustdoc and tests on every pull request
    ├── workflows/refresh.yml  # the weekly matrix, the site and its deploy
    └── ISSUE_TEMPLATE/     # "wrong result" and "add a target or crate"
```


## Building and running

You need Rust 1.85 or newer ([install with rustup](https://rustup.rs/)). `tierwatch probe`
also needs rustup and curl on `PATH`.

```sh
git clone https://github.com/romunac/tierwatch
cd tierwatch
cargo build
cargo test --workspace
cargo run -p tierwatch -- --help
```

To build the catalog from the saved rustc output in this repository, with no extra
toolchains:

```sh
cargo run -p tierwatch -- targets --from tests/fixtures/rustc --out targets.json
```

To build it live, install the toolchains from `config/toolchains.toml` first:

```sh
for t in nightly-2026-12-09 1.100 1.96 1.92 1.88; do
  rustup toolchain install "$t" --profile minimal
done
cargo run -p tierwatch -- targets
```

To run one build check, install the toolchain to check with, then probe:

```sh
rustup toolchain install 1.78 --profile minimal
cargo run -p tierwatch -- probe heapless --target thumbv7em-none-eabihf --toolchain 1.78
```

The test that runs this check for real needs the network and Rust 1.78, so it is skipped
by default. Run it with:

```sh
cargo test -p tierwatch --test probe_cli -- --ignored
```

To run part of the weekly matrix, pin the versions, run a job and merge it. `--crate`
and `--target` narrow a job; leave them out for the whole matrix of one toolchain:

```sh
rustup toolchain install stable 1.88 --profile minimal
cargo build --release -p tierwatch
target/release/tierwatch versions
target/release/tierwatch matrix --toolchain 1.88 --crate heapless --out jobs/job-1.88.json
target/release/tierwatch merge
```

`merge` writes `results/<today>.json` and lists every check that no job file covers.

To render the site from the newest file in `results/`, with the changes since the file
before it, and open it in a browser:

```sh
target/release/tierwatch targets --from tests/fixtures/rustc   # or live, as above
target/release/tierwatch site --out site
xdg-open site/index.html   # macOS: open site/index.html
```

`site` refuses an output directory that already holds files, so remove `site/` before
rendering again.

## Roadmap

| Milestone | Done when |
| --- | --- |
| M0 Skeleton (done) | Workspace, licences, README, CI with fmt, clippy and tests green |
| M1 Target catalog (done) | `tierwatch targets` writes `targets.json` from a pinned nightly, with stable availability per toolchain |
| M2 One build check (done) | `tierwatch probe heapless --target thumbv7em-none-eabihf --toolchain 1.78 --mode msrv-aware` prints one result |
| M3 The matrix (done) | A weekly workflow checks every toolchain and target pair for the 50 crates and saves one dated results file |
| M4 The site (done) | GitHub Pages shows a target table and a crate × toolchain grid per target |
| M5 Launch (in progress) | Public repository and live site (done), good first issues for new contributors (done), and a short write-up of the first results |

## Contributing

Contributions are welcome, especially reports of wrong results and requests for targets or
crates. Issues labelled
[`good first issue`](https://github.com/romunac/tierwatch/labels/good%20first%20issue)
are small and self-contained. See [CONTRIBUTING.md](CONTRIBUTING.md), and
[CHANGELOG.md](CHANGELOG.md) for what has changed.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed
as above, without any additional terms or conditions.

### Results data

The results data that tierwatch publishes, the dated results files on the `data` branch
and the JSON files under `data/` on the site, is dedicated to the public domain under
[CC0 1.0 Universal](LICENSE-DATA). Reuse it in any way, with or without credit. The code
stays under MIT OR Apache-2.0 as above.
