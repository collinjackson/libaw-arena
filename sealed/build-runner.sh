#!/usr/bin/env bash
# Builds the programs `sealed/author` packs a bot in (runner/): `runner`, `python-runner` and `opponent`.
# Prints the folder they are in and their SHA-256s, which are the ones in RUNNERS if the source is the same.
# THIRD_PARTY_NOTICES, beside them, is the license of everything inside them: publish it with them.
# Needs Docker. About 10 minutes on 4 cores.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${OUT:-$HERE/out/runners}
CTX=$(mktemp -d); trap 'rm -rf "$CTX"' EXIT
mkdir -p "$CTX/sealed" "$OUT"
(cd "$HERE/.." && tar c --exclude target Cargo.toml crates maps/skirmish.json sealed/runner) | tar x -C "$CTX"
docker buildx build --platform linux/amd64 -f "$HERE/runner/Dockerfile" --output "type=local,dest=$OUT" "$CTX" >&2
echo "$OUT"
cd "$OUT" && sha256sum runner python-runner opponent THIRD_PARTY_NOTICES
