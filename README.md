# tierwatch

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

> **Status: early development (milestone M0).** The workspace, core data types, tests and
> CI are in place. The commands below exist but do not collect data yet. See
> [Roadmap](#roadmap).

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

## Planned scope for version 1

- **12 targets:** bare-metal Arm Cortex-M (`thumbv6m`, `thumbv7m`, `thumbv7em`,
  `thumbv8m.main`), RISC-V (`riscv32imc`, `riscv32imac`), `armv7r-none-eabihf`,
  `aarch64-unknown-none`, and Linux on x86_64, aarch64 and armv7. QNX 8.0 targets are
  tracked as metadata only.
- **4 toolchains:** current stable and the stable releases from about 6, 12 and 18 months
  earlier, never older than 1.78.
- **50 hand-picked crates** that support `no_std`, such as heapless, serde, libm,
  bitflags, embedded-hal and critical-section.
- **Output:** a static site on GitHub Pages and the raw JSON, refreshed weekly.

Not in version 1: tier 3 targets (they need nightly and `-Zbuild-std`), linking or running
tests, and feature combinations beyond "default features" on Linux and
`default-features = false` on bare metal.

## How it works

The tool is four steps. Each step reads and writes plain files, so you can run any one of
them on your machine with the same command CI uses.

| Step | Command | Does |
| --- | --- | --- |
| 1 | `tierwatch targets` | Reads rustc's target metadata and writes `targets.json` |
| 2 | `tierwatch probe` | Runs one `cargo check` of one crate for one target and toolchain |
| 3 | `tierwatch merge` | Combines per-job results into one dated results file |
| 4 | `tierwatch site` | Renders the static site |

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

`outcome.status` is one of `pass`, `compile-error`, `resolve-error`,
`target-unavailable`, `timeout` or `infra-error`. Only `compile-error` and
`resolve-error` count against a crate; the others are about the target, the toolchain or
the CI runner.

## Repository layout

```text
tierwatch/
├── Cargo.toml              # workspace
├── crates/
│   ├── tierwatch-core/     # data types and pure logic, no I/O
│   └── tierwatch/          # command-line tool: processes, HTTP, files
└── .github/
    ├── workflows/ci.yml    # fmt, clippy and tests on every pull request
    └── ISSUE_TEMPLATE/     # "wrong result" and "add a target or crate"
```

Config files (`config/targets.toml`, `config/toolchains.toml`, `config/crates.toml`), HTML
templates and test fixtures arrive with the milestones that use them.

## Building and running

You need Rust 1.85 or newer ([install with rustup](https://rustup.rs/)).

```sh
git clone <this repository>
cd tierwatch
cargo build
cargo test --workspace
cargo run -p tierwatch -- --help
```

## Roadmap

| Milestone | Done when |
| --- | --- |
| **M0 Skeleton** (current) | Workspace, licences, README, CI with fmt, clippy and tests green |
| M1 Target catalog | `tierwatch targets` writes `targets.json` from a pinned nightly, with stable availability per toolchain |
| M2 One build check | `tierwatch probe heapless --target thumbv7em-none-eabihf --toolchain 1.78 --mode msrv-aware` prints one result |
| M3 The matrix | A weekly workflow checks every toolchain and target pair for the 50 crates and saves one dated results file |
| M4 The site | GitHub Pages shows a target table and a crate × toolchain grid per target |
| M5 Launch | A short write-up of the first results, and good first issues for new contributors |

## Contributing

Contributions are welcome, especially reports of wrong results and requests for targets or
crates. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed
as above, without any additional terms or conditions.
