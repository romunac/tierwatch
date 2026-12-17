# Contributing to tierwatch

Thanks for helping. tierwatch is young, so small, focused pull requests are the easiest to
review.

## Reporting a wrong result or asking for coverage

Open an issue with one of the templates:

- **Wrong result:** a target or crate result looks wrong. Include the target triple, the
  crate and version, the toolchain, and the command you ran if you checked it yourself.
- **Add a target or crate:** tell us who relies on it, for example a vendor toolchain that
  pins a compiler.

## Setting up

You need Rust 1.85 or newer. Then:

```sh
git clone https://github.com/romunac/tierwatch
cd tierwatch
cargo build
cargo test --workspace
cargo run -p tierwatch -- --help
```

You do not need to run the weekly matrix to work on the site or on likely causes. The
`data` branch holds every real results file, so you can render the site from them with
no extra toolchains:

```sh
git fetch origin data
mkdir -p results
git archive FETCH_HEAD results | tar -x
cargo build -p tierwatch
target/debug/tierwatch targets --from tests/fixtures/rustc --out targets.json
bash .github/scripts/render-site.sh target/debug/tierwatch results targets.json site
```

That is the script the weekly run uses, so what you see is what gets published, apart
from `sitemap.xml`, which needs the GitHub Actions variables. Open `site/index.html` in
a browser. Remove `site/` before rendering again; `site` refuses an output directory
that already holds files.

To check the pages are well formed, as CI does:

```sh
TIERWATCH_SITE="$PWD/site" cargo test -p tierwatch --test site_check -- --ignored
```

## Finding something to work on

Issues labelled `good first issue` are small and come with a pointer to the code to
change. If you want to take one, say so in the issue so two people do not do the same
work. For anything larger, open an issue to agree on the approach before you write the
code.

## Before you open a pull request

CI runs these commands, so run them locally first:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D warnings" cargo doc -p tierwatch-core --no-deps
```

If your change is one a user of the site or the command-line tool will notice, add a
line for it under "Unreleased" in `CHANGELOG.md`.

The workspace turns on `clippy::pedantic` and warns on missing docs, and CI treats
warnings as errors. CI also renders the site from the real results on the `data` branch
with `.github/scripts/render-site.sh`, the same script the weekly workflow uses, so a
change that would break the weekly run fails on your pull request.

## Where code goes

- `crates/tierwatch-core` holds data types and pure functions. No file access, no
  processes, no network. Anything here should be easy to unit test.
- `crates/tierwatch` is the command-line tool. It does the I/O and calls into the core.

The site's pages are built in `crates/tierwatch-core/src/site.rs`, with the compiler
pages in `site/toolchain_page.rs` next to it; `history.rs` summarises runs for the history
page, and `lock_report.rs` matches a `Cargo.lock` for `tierwatch lockfile`. That
command lives in `crates/tierwatch/src/lockfile.rs`, and `project_toolchain.rs` next to
it reads a project's `rust-toolchain.toml` and `Cargo.toml`.

Split a module into its own crate only when it grows past about 500 lines.

## Explaining a new kind of failure

If the site shows the same kind of compiler error for several crates with no "Likely
cause", teach `crates/tierwatch-core/src/diagnose.rs` the pattern: add a `Cause` or
extend a match, write its plain-language explanation, and add a test with the real error
line from the results file. Match on the error code and stable wording, not on a crate
name, and keep the hint honest: it is shown next to the raw error, never instead of it.

## Changing the JSON format

The JSON that tierwatch publishes is a public interface. If you change a type in
`tierwatch-core`, update or add a test that pins the exact JSON, and mention the change
in the pull request.

## Changing toolchains or tracked targets

`config/toolchains.toml` and `config/targets.toml` drive the catalog. After changing the
toolchains, refresh the saved rustc output as `tests/fixtures/README.md` describes, so
the tests keep using real compiler output.

## Adding or removing a crate

`config/crates.toml` lists the crates that get build checks, under the heading each one
appears under on the site. A crate belongs on the list when embedded or safety-critical
projects commonly depend on it, it builds with `default-features = false` on bare-metal
targets, and it is not tied to one architecture (crates like `cortex-m` are better
covered by their own CI). Run the tests afterwards: one of them checks that the list is
valid and has exactly 50 entries, so a swap keeps the count and a change in size updates
that test and the README.

## Dependencies

Keep the list short. Every dependency must use a permissive licence that is compatible
with MIT OR Apache-2.0.

## Licence of contributions

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed
as MIT OR Apache-2.0, without any additional terms or conditions.
