#!/bin/sh
# Builds the example bots the test games are played against into runner/examples/.
set -eu
cd "$(dirname "$0")/.."
mkdir -p runner/examples
for b in greedy random hinted; do
  cargo build --release --locked --target wasm32-unknown-unknown --manifest-path "bots/$b/Cargo.toml" --target-dir "${EXAMPLES_TARGET:-bots/$b/target}"
  cp "$(ls "${EXAMPLES_TARGET:-bots/$b/target}"/wasm32-unknown-unknown/release/*"$b"*.wasm | head -1)" "runner/examples/$b.wasm"
done
