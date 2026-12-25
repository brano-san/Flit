#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
status=0
cargo fmt --all --check || status=1
cargo run -p xtask --locked || status=1
if command -v cargo-deny >/dev/null; then
    cargo deny --all-features --locked check -D license-exception-not-encountered || status=1
else
    printf 'cargo-deny is not installed: licenses, sources and advisories are not checked\n' >&2
fi
cargo clippy --workspace --all-targets --features flit-platform-linux/agent,flit-platform-linux/bench,flit/profile -- -D warnings || status=1
cargo test --workspace -- --test-threads=2 || status=1
cargo test --manifest-path fuzz/Cargo.toml --locked --lib -- --test-threads=2 || status=1
exit "$status"
