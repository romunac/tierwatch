# Changelog

All notable changes to tierwatch are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). tierwatch has no release yet,
so everything is under "Unreleased"; the results site and its JSON change with every
push to `main` and every weekly run.

## Unreleased

### Command-line tool

- `tierwatch lockfile` checks a project's `Cargo.lock` against the newest weekly results:
  for each crate tierwatch checks, whether it builds on the project's compiler and
  targets, and which release to try if it does not.
  - Without `--toolchain`, it reads the channel from `rust-toolchain.toml` (or the older
    `rust-toolchain`), or else the `rust-version` in `Cargo.toml`.
  - Without `--target`, it uses the targets that `rust-toolchain.toml` lists and the
    weekly run checks, or else every checked target.
  - `--deny-failures` exits with status 2 when a crate at the locked version fails, for
    CI; `--json` prints the report as JSON.
  - It gives the `cargo update --precise` command for the release to try, warns when the
    results are more than two weeks old, and names the nearest checked compiler when
    the one asked for was not checked.
- `tierwatch toolchains` says which stable compilers the weekly run should check on a
  given day, by Rust's six-week release schedule; `--check` exits with status 3 when
  `config/toolchains.toml` is out of date.
- `tierwatch probe`, `versions`, `matrix`, `merge`, `targets` and `site` make up the
  weekly pipeline. A check that fails because of a runner problem is tried once more.
- `tierwatch --help` lists `lockfile` and `probe` first and ends with examples.

### Results site

- A page per target, per crate and per compiler, a list of all crates, and a history
  of every weekly run.
- Each failure shows its first compiler error and a likely cause in plain words; target
  pages open with the failures grouped by cause.
- Each crate names the newest release that declares support for each older compiler,
  and the site says how long a failure has lasted and what changed since the previous
  run.
- `data/latest.json` always holds the newest results; every results file is on the
  `data` branch, dedicated to the public domain under CC0 1.0.
- Each page has its own description for search engines and link previews, and the site
  has a sitemap.
- The front page shows how to check your own project, when the next run is due, and
  release dates for each compiler. Every page links the source code and the form for
  reporting a wrong result.
- Tables keep their first column in place when they scroll sideways, and every coloured
  cell also carries a word and a symbol.

### Project

- CI runs rustfmt, clippy (pedantic), rustdoc and the tests on stable and on Rust 1.85,
  and renders the site from the real results with the weekly run's own script, checking
  that every page is well formed.
- The weekly run summarises itself on its GitHub Actions page and warns when the
  compiler list is out of date.
- The README opens with a quick start and a ready GitHub Actions step;
  CONTRIBUTING explains how to render the site locally, and pull requests get a short
  template.
