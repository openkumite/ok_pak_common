#!/bin/sh
# Every check of this project.
set -e
cd "$(dirname "$0")"
cargo fmt --check -p ok_pak_common -p ok_pak_assets
cargo clippy --workspace --all-features --all-targets -- -D warnings
cargo clippy --target wasm32-wasip1 --workspace -- -D warnings
cargo test --workspace --all-features
