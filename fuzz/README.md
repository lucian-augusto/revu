# Fuzzing

Fuzz targets for the parsers of text that other people write. Each one
passes when the parser returns a value or an error, never a panic, within
the time limit, and the value keeps the promises noted in the target.

| Target | Parses | Written by |
|---|---|---|
| `patch` | a file's diff (`Patch::parse`, `FileDiff::from_patch`) | the pull request's author |
| `pull_request_ref` | `owner/name#number` | whoever types it, or a link |
| `web_url` | a link before it reaches the browser (`WebUrl::parse`) | GitHub data, from other people |
| `config` | the config file | the user |
| `open_box` | what's typed or pasted in the PR list's "open a pull request" box | whoever wrote the link |
| `markdown` | descriptions and comments, rendered as Markdown and as written (first byte: the width) | anyone who can open a pull request or comment |

This is its own Cargo workspace, so the app's builds, MSRV and checks never
see it. It has its own lockfile, copied from the root's, so it brings in
nothing `cargo-deny` and Dependabot's cooldown haven't seen. Dependabot updates
only the root; `fuzz/Cargo.lock` may lag behind it, but never get ahead:
`fuzz/check-lockfile.sh` (run by CI's `fuzz-check`) fails on any version newer
than the root's. Refresh it from the root when the app gains a dependency
(`--locked` fails until then) or to catch up with updates:

```sh
cp Cargo.lock fuzz/Cargo.lock
cargo metadata --manifest-path fuzz/Cargo.toml --format-version 1 >/dev/null
```

## Running

Needs the nightly toolchain and `cargo-fuzz`:

```sh
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz --locked
```

From the repository's root:

```sh
mkdir -p fuzz/corpus/patch
cargo +nightly fuzz run patch fuzz/corpus/patch fuzz/seeds/patch -- -max_total_time=300 -timeout=2
```

`fuzz/seeds/<target>/` holds a few real-shaped inputs to start from, and
is committed: without them the fuzzer rarely gets past a diff's first
line or a link's scheme. `fuzz/corpus/` keeps the inputs found so far
(the first folder named is where new ones go) and `fuzz/artifacts/` the
ones that failed; neither is committed. A failure is reproduced with
`cargo +nightly fuzz run <target> fuzz/artifacts/<target>/<file>`, then
fixed with a regular unit test beside the parser, so it stays fixed
without the fuzzer.

## In CI

- **Every pull request:** `cargo check` of `fuzz/` (the `fuzz-check` job in
  `.github/workflows/ci.yml`), so a rename in a crate the targets call
  fails there.
- **Weekly,** and by hand from the Actions tab: ClusterFuzzLite
  (`.github/workflows/fuzz.yml`, built by `.clusterfuzzlite/`) fuzzes
  every target for 30 minutes in all, starting from the seeds, with diffs
  up to 64 KiB. It keeps no inputs between runs (the workflow says why).
- **A pull request that changes the fuzzing setup** also gets a 2-minute
  run, so a broken setup shows there.

A crash fails the run, and the input that caused it is in the run's
artifacts: reproduce it as above.
