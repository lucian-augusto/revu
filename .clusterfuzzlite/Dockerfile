# ClusterFuzzLite builds the fuzz targets in this image (see
# .github/workflows/fuzz.yml). OSS-Fuzz's Rust builder has nightly Rust and
# cargo-fuzz built in. Pinned by digest; Dependabot keeps it up to date.
FROM gcr.io/oss-fuzz-base/base-builder-rust:v1@sha256:503035e2840f0e084684762b6b1ba4e5bde4a9999f2246ce9d4772f670812ea2
COPY . $SRC/revu
WORKDIR $SRC/revu
COPY .clusterfuzzlite/build.sh $SRC/
