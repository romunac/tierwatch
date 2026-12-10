# Test fixtures

`rustc/` holds real output of the toolchains in `config/toolchains.toml`,
trimmed to the tracked targets plus a few edge cases: `avr-none` (no
description), `aarch64-unknown-uefi` (no `std` value) and the QNX 8.0 targets
under their old names (`*-nto-qnx800`), which only Rust 1.96 and older know.
Each kept target is unchanged; only the others are removed.

`targets.json` is what `tierwatch targets` writes from those files. The tests
compare against it byte for byte.

## Refreshing after a toolchain change

Run from the repository root with the toolchains installed
(`rustup toolchain install <name> --profile minimal`).

```sh
NIGHTLY=nightly-2026-12-09            # the nightly in config/toolchains.toml
KEEP=tests/fixtures/rustc/keep.txt    # the triples to keep
rustc +$NIGHTLY -Z unstable-options --print all-target-specs-json \
  | jq --rawfile keep "$KEEP" \
      'with_entries(select(.key as $k | $keep | split("\n") | index($k)))' \
  > tests/fixtures/rustc/all-target-specs.json
for v in 1.100 1.96 1.92 1.88; do      # the stable list in config/toolchains.toml
  rustc +$v --print target-list | grep -xF -f "$KEEP" \
    > tests/fixtures/rustc/target-list-$v.txt
done
cargo run -p tierwatch -- targets --from tests/fixtures/rustc \
  --out tests/fixtures/targets.json
```

Review the diff of `targets.json` before committing it.
