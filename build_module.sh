#!/bin/sh
# Build a pak builder as the module OpenKumite loads: OUT/NAME.builder.
# usage: sh build_module.sh ../ok_NAME_pak_builder OUT
set -e
out=$(mkdir -p "$2" && cd "$2" && pwd)
cd "$1"
name=$(basename "$PWD" | sed 's/^ok_//; s/_pak_builder$//')
target=${CARGO_TARGET_DIR:-$PWD/target}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
rustup target add wasm32-wasip1 >/dev/null 2>&1 || true
sh build_logic.sh
# (no path of this computer in what is published; every browser with SIMD, all since 2021)
# shellcheck disable=SC2086 # CARGO_ARGS: several
CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=~$(printf '\037')-Ctarget-feature=+simd128" \
    cargo build $CARGO_ARGS --profile dist --target wasm32-wasip1 -p "ok_${name}_pak_builder" --example module
# shellcheck disable=SC2086
cargo run $CARGO_ARGS --quiet -p "ok_${name}_pak_builder" -- --module "$target/wasm32-wasip1/dist/examples/module.wasm" "$name" "$version" "$out/$name.builder"
