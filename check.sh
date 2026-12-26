#!/bin/sh
set -eu

cd "$(dirname "$0")"

./format.sh --check
cargo clippy --all-targets -- -D warnings
cargo check --no-default-features
RUSTFLAGS='' cargo check --target wasm32-unknown-unknown
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
