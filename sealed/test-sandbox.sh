#!/usr/bin/env bash
# Tests the sandbox of the loader image IMAGE (`docker load` of what build-loader.sh makes), with the rights that a
# container has in Confidential Space: root with Docker's usual capabilities, no_new_privs, and neither a seccomp
# filter nor an AppArmor profile of the container's own.
#   sealed/test-sandbox.sh IMAGE [go test flags, such as -test.v]
set -euo pipefail
cd "$(dirname "$0")"; IMAGE=$1; shift
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
GOOS=linux GOARCH=amd64 CGO_ENABLED=0 go test -c -o "$T/check.test" ./loader
docker run --rm --cpus 2 --memory 4g --memory-swap 4g --security-opt no-new-privileges --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
  -v "$T:/kit:ro" -w /tmp --entrypoint /kit/check.test "$IMAGE" -test.timeout 10m "$@"
