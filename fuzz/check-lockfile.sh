#!/usr/bin/env bash
# Fails when fuzz/Cargo.lock holds a crate version the root lockfile hasn't
# vetted: newer than the root's newest version in the same semver-compatible
# series (same major, or same 0.minor), or in a series the root doesn't have.
# Older versions pass, so a root-only update (what Dependabot sends) doesn't
# need a refresh here. Crates the root doesn't have at all (the fuzzer's own)
# are not checked.
#
# Usage: fuzz/check-lockfile.sh [root lockfile] [fuzz lockfile]
set -euo pipefail

root=${1:-Cargo.lock}
fuzz=${2:-fuzz/Cargo.lock}

drift=$(awk -F'"' '
    # "1.2.3" -> "1", "0.4.13" -> "0.4", "0.0.7" -> "0.0.7"
    function series(v,   p) {
        split(v, p, /[.+-]/)
        if (p[1] + 0 > 0) return p[1]
        if (p[2] + 0 > 0) return "0." p[2]
        return "0.0." p[3]
    }
    # 1 when a is newer than b. Same numbers but different text (pre-release,
    # build metadata) counts as newer, to fail safe.
    function newer(a, b,   x, y, i) {
        split(a, x, /[.+-]/); split(b, y, /[.+-]/)
        for (i = 1; i <= 3; i++) {
            if (x[i] + 0 > y[i] + 0) return 1
            if (x[i] + 0 < y[i] + 0) return 0
        }
        return a != b
    }
    /^name = /     { n = $2 }
    /^version = "/ {
        k = n " " series($2)
        if (FILENAME == ARGV[1]) {
            known[n]
            if (!(k in top) || newer($2, top[k])) top[k] = $2
        } else if (n in known) {
            if (!(k in top)) print n, $2, "(the root has no " series($2) ".x)"
            else if (newer($2, top[k])) print n, $2, "(the root has " top[k] ")"
        }
    }
' "$root" "$fuzz")

if [ -n "$drift" ]; then
    echo "$fuzz has versions $root hasn't vetted:"
    echo "$drift"
    echo "refresh it as fuzz/README.md says"
    exit 1
fi
