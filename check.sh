#!/bin/sh
# Every check of this project.
set -e
cd "$(dirname "$0")"
cargo fmt --check
cargo clippy --all-features --all-targets -- -D warnings
cargo clippy --target wasm32-wasip1 -- -D warnings
cargo test --all-features
