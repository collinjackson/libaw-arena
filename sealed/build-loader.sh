#!/usr/bin/env bash
# Builds the loader image reproducibly and prints its digest. Two independent builders, one recipe:
#
#   ./build-loader.sh local    Docker on this machine: writes $OUT/loader-$VARIANT.oci.tar
#                              (OUT defaults to ./out) and prints the image's digest
#   PROJECT=... REPO=... [REGION=us-central1] [BUILD_SA=...] [STAGING=gs://...] ./build-loader.sh cloud
#                              Cloud Build: pushes REGION-docker.pkg.dev/PROJECT/REPO/loader:$VARIANT
#                              and prints the digest Artifact Registry reports. BUILD_SA is the
#                              build's service account (email), STAGING a gs:// folder for the
#                              uploaded source; both optional
#
# The recipe: BuildKit pinned by digest (moby/buildkit v0.26.2) in a docker-container builder,
# linux/amd64, SOURCE_DATE_EPOCH=0 with rewrite-timestamp (every file and the image config get the
# same fixed time), no provenance or SBOM attestations (they carry build times and hosts), OCI media
# types. loader/Dockerfile pins both bases and the Go toolchain by digest and builds with -trimpath
# and no build ID. The build context is go.mod, loader/ and transcript/ (no tests), and the Rust crates of arena-api.
#
# The same source gives the same digest from either builder. An owner runs `local` and pins the
# digest it prints, not one anyone handed them.
# VARIANT (default release) changes only a label: VARIANT=tampered gives the same loader under
# another digest, for testing that a policy refuses it.
set -euo pipefail
VARIANT=${VARIANT:-release}; WHERE=${1:-local}
BUILDKIT=moby/buildkit:v0.26.2@sha256:de10faf919fc71ba4eb1dd7bd6449566d012b0c9436b1c61bfee21d621b009aa
BUILDER=${BUILDER:-sealed-repro}
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${OUT:-$HERE/out}
FLAGS=(--platform linux/amd64 -f loader/Dockerfile --build-arg SOURCE_DATE_EPOCH=0 --build-arg "VARIANT=$VARIANT"
       --provenance=false --sbom=false --no-cache)
# The digest of the one image manifest in an OCI archive (what a registry reports once pushed).
digest_of() { tar -xOf "$1" index.json | python3 -I -c 'import json,sys; m=json.load(sys.stdin)["manifests"]; assert len(m)==1, m; print(m[0]["digest"])'; }
# Only what the image is built from goes into the context.
CTX=$(mktemp -d); trap 'rm -rf "$CTX"' EXIT
mkdir -p "$CTX/loader" "$CTX/transcript"
cp "$HERE/go.mod" "$CTX/"
cp "$HERE/loader/Dockerfile" "$CTX/loader/"
for f in "$HERE"/loader/*.go "$HERE"/transcript/*.go; do
  case $f in *_test.go) ;; *) cp "$f" "$CTX/$(basename "$(dirname "$f")")/" ;; esac
done
# arena-api: the tracked and new files of the crates it is built from.
(cd "$HERE/.." && for f in Cargo.toml Cargo.lock crates sealed/runner; do [ -e "$f" ] && find "$f" -name target -prune -o -type f -print; done \
  | grep -v -e '/tests/' -e '^sealed/runner/python/' -e '^sealed/runner/licenses/' | sort | tar cf - -T -) | (mkdir -p "$CTX/api" && tar xf - -C "$CTX/api")
if [ "$WHERE" = local ]; then
  docker buildx inspect "$BUILDER" >/dev/null 2>&1 || \
    docker buildx create --name "$BUILDER" --driver docker-container --driver-opt "image=$BUILDKIT" >/dev/null
  mkdir -p "$OUT"
  (cd "$CTX" && nice docker buildx build --builder "$BUILDER" "${FLAGS[@]}" \
     --output "type=oci,dest=$OUT/loader-$VARIANT.oci.tar,rewrite-timestamp=true,oci-mediatypes=true" . >&2)
  digest_of "$OUT/loader-$VARIANT.oci.tar"
  exit
fi
[ "$WHERE" = cloud ] || { echo "usage: $0 local|cloud" >&2; exit 2; }
: "${PROJECT:?PROJECT=your GCP project}" "${REPO:?REPO=your Artifact Registry repository}"
REGION=${REGION:-us-central1}
IMG=$REGION-docker.pkg.dev/$PROJECT/$REPO/loader:$VARIANT
cat > "$CTX/cloudbuild.yaml" <<YAML
steps:
- name: gcr.io/cloud-builders/docker
  entrypoint: bash
  args:
  - -c
  - |
    set -euo pipefail
    docker buildx version
    docker buildx create --name $BUILDER --driver docker-container --driver-opt image=$BUILDKIT --use
    docker buildx build ${FLAGS[*]} --output type=oci,dest=/workspace/loader.oci.tar,rewrite-timestamp=true,oci-mediatypes=true .
    tar -xOf /workspace/loader.oci.tar index.json
    docker buildx build ${FLAGS[*]/--no-cache/} --output type=image,name=$IMG,push=true,rewrite-timestamp=true,oci-mediatypes=true .
options:
  logging: CLOUD_LOGGING_ONLY
YAML
EXTRA=()
[ -z "${BUILD_SA:-}" ] || EXTRA+=(--service-account "projects/$PROJECT/serviceAccounts/$BUILD_SA")
[ -z "${STAGING:-}" ] || EXTRA+=(--gcs-source-staging-dir "$STAGING")
gcloud builds submit "$CTX" --project "$PROJECT" --region "$REGION" --config "$CTX/cloudbuild.yaml" ${EXTRA[@]+"${EXTRA[@]}"} >&2
gcloud artifacts docker images describe "$IMG" --format='value(image_summary.digest)'
