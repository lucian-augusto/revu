#!/bin/bash -eu
# Builds every fuzz target in fuzz/ for ClusterFuzzLite, with its seeds.
cd "$SRC/revu"
# Fails if fuzz/Cargo.lock is out of date, rather than resolving afresh.
cargo fetch --locked --manifest-path fuzz/Cargo.toml
cargo fuzz build -O --debug-assertions
for source in fuzz/fuzz_targets/*.rs; do
	target=$(basename "${source%.rs}")
	cp "fuzz/target/x86_64-unknown-linux-gnu/release/$target" "$OUT/"
	# ClusterFuzzLite starts a target's corpus from <target>_seed_corpus.zip.
	(cd "fuzz/seeds/$target" && zip -q -r "$OUT/${target}_seed_corpus.zip" .)
done
# Diffs longer than libFuzzer's default 4 KiB, to reach slow paths that
# only show on large ones.
printf '[libfuzzer]\nmax_len = 65536\n' > "$OUT/patch.options"
# Descriptions and comments as long as GitHub allows (65,536 characters):
# deep nesting only costs much on large ones.
printf '[libfuzzer]\nmax_len = 65536\n' > "$OUT/markdown.options"
