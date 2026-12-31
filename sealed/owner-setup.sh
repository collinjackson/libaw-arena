#!/usr/bin/env bash
# The owner's side of a sealed bot, in the OWNER's own Google Cloud project: the KMS key, the bundle
# bucket, one workload identity pool and provider whose attribute condition is the key-release
# policy (pinned to the loader digest and to this bundle, key and provider), the grants to that
# pool and nothing else, and Cloud KMS data-access audit logs. Reruns skip what exists and update
# the policy, so rerun it with a new DIGEST to move to a new loader. README.md explains each clause.
#
#   PROJECT=my-project RING=sealed KEY=my-bot-v1 POOL=my-bot-v1 PROVIDER=my-bot-v1 \
#   BUNDLE=gs://my-project-my-bot-v1/bundle DIGEST=sha256:... \
#   OPERATOR_PROJECT=... OPERATOR_SA=...@....iam.gserviceaccount.com ./owner-setup.sh
#
# Required:
#   PROJECT           your project (holds the key, the bucket and the pool)
#   KEY, POOL, PROVIDER   names for the key, the pool and its provider. One key, one pool and one
#                     bucket for each version of a bot: the grants go to every identity in the pool
#   BUNDLE            gs://BUCKET/PREFIX where you upload PREFIX.enc and PREFIX.dek (seal writes them)
#   DIGEST            the loader digest you rebuilt (build-loader.sh local). A comma-separated list
#                     during a loader update: add the new one, then drop the old one
#   OPERATOR_PROJECT  the project the arena's bot VMs run in (from the operator)
#   OPERATOR_SA       the service account those VMs run as (from the operator)
# Optional:
#   REGION (us-central1), RING (sealed), MIN_SWVERSION (261100: the Confidential Space image
#   version tested in December 2026; raise it when Google ships a security fix), AUDIT (1; 0 skips
#   turning on the KMS audit logs)
set -uo pipefail
: "${PROJECT:?}" "${KEY:?}" "${POOL:?}" "${PROVIDER:?}" "${BUNDLE:?gs://BUCKET/PREFIX}" "${DIGEST:?sha256:...}"
: "${OPERATOR_PROJECT:?from the operator}" "${OPERATOR_SA:?from the operator}"
REGION=${REGION:-us-central1}; RING=${RING:-sealed}; MIN_SWVERSION=${MIN_SWVERSION:-261100}
case $BUNDLE in gs://*/?*) ;; *) echo "BUNDLE must be gs://BUCKET/PREFIX" >&2; exit 2 ;; esac
N=$(gcloud projects describe "$PROJECT" --format='value(projectNumber)') || exit 1
g() { echo "+ gcloud $*" >&2; gcloud "$@" --project "$PROJECT" -q 2>&1 | grep -v -e '^Updated IAM' -e '^bindings:' -e '^- members' -e '^  ' -e '^etag' -e '^version' >&2; }
KMS_KEY=projects/$PROJECT/locations/$REGION/keyRings/$RING/cryptoKeys/$KEY
POOLPATH=projects/$N/locations/global/workloadIdentityPools/$POOL
WIP=//iam.googleapis.com/$POOLPATH/providers/$PROVIDER
BUCKET=${BUNDLE#gs://}; BUCKET=${BUCKET%%/*}

g kms keyrings create "$RING" --location "$REGION"
g kms keys create "$KEY" --location "$REGION" --keyring "$RING" --purpose encryption
g storage buckets create "gs://$BUCKET" --location "$REGION" --uniform-bucket-level-access --public-access-prevention
# A display name is at most 32 characters.
g iam workload-identity-pools create "$POOL" --location global --display-name "$(printf 'sealed %s' "$POOL" | cut -c1-32)"

# The key-release policy. STS refuses the token exchange unless every clause holds, so a VM failing
# one gets no credential at all, for the key or the bundle.
DIGESTS=$(echo "$DIGEST" | sed "s/[^,]*/'&'/g; s/,/, /g")
COND="assertion.swname == 'CONFIDENTIAL_SPACE'
 && 'STABLE' in assertion.submods.confidential_space.support_attributes
 && int(assertion.swversion[0]) >= $MIN_SWVERSION
 && assertion.dbgstat == 'disabled-since-boot'
 && assertion.secboot == true
 && assertion.hwmodel == 'GCP_AMD_SEV'
 && assertion.submods.container.image_digest in [$DIGESTS]
 && assertion.submods.container.restart_policy == 'Never'
 && assertion.submods.container.env.BUNDLE == '$BUNDLE'
 && assertion.submods.container.env.KMS_KEY == '$KMS_KEY'
 && assertion.submods.container.env.WIP == '$WIP'
 && assertion.submods.gce.project_id == '$OPERATOR_PROJECT'
 && '$OPERATOR_SA' in assertion.google_service_accounts"
MAP="google.subject=assertion.sub,attribute.image_digest=assertion.submods.container.image_digest,attribute.bundle=assertion.submods.container.env.BUNDLE"
if gcloud iam workload-identity-pools providers describe "$PROVIDER" --project "$PROJECT" --location global --workload-identity-pool "$POOL" >/dev/null 2>&1; then
  g iam workload-identity-pools providers update-oidc "$PROVIDER" --location global --workload-identity-pool "$POOL" \
    --attribute-mapping "$MAP" --attribute-condition "$COND"
else
  g iam workload-identity-pools providers create-oidc "$PROVIDER" --location global --workload-identity-pool "$POOL" \
    --issuer-uri https://confidentialcomputing.googleapis.com/ --allowed-audiences https://sts.googleapis.com \
    --attribute-mapping "$MAP" --attribute-condition "$COND"
fi
# The pool, and nobody else, may use the key and read the bundle. A new pool takes a moment to be known everywhere.
E=$(mktemp); trap 'rm -f "$E"' EXIT
grant() { local i; for i in $(seq 24); do gcloud "$@" --project "$PROJECT" -q >/dev/null 2>"$E" && return; sleep "${GRANT_WAIT:-5}"; done; cat "$E" >&2; exit 1; }
grant kms keys add-iam-policy-binding "$KEY" --location "$REGION" --keyring "$RING" \
  --member "principalSet://iam.googleapis.com/$POOLPATH/*" --role roles/cloudkms.cryptoKeyDecrypter
grant storage buckets add-iam-policy-binding "gs://$BUCKET" \
  --member "principalSet://iam.googleapis.com/$POOLPATH/*" --role roles/storage.objectViewer
# Cloud KMS data-access audit logs: every key release (Decrypt) is then a log line in your project,
# naming the attested VM, that the operator can't suppress. Reconcile them against the published
# schedule (README.md). Project-wide for the KMS service.
if [ "${AUDIT:-1}" = 1 ]; then
  # Exits 0 if both kinds are logged with nobody exempted; with "add", first adds the kinds that are missing.
  logged() { python3 -I -c '
import json, sys
p = json.load(open(sys.argv[1]))
rows = [l for a in p.get("auditConfigs", []) if a["service"] in ("cloudkms.googleapis.com", "allServices") for l in a.get("auditLogConfigs", []) if l["logType"] != "ADMIN_READ"]
missing = {"DATA_READ", "DATA_WRITE"} - {l["logType"] for l in rows}
if sys.argv[2:] == ["add"] and missing:
    all_ = p.setdefault("auditConfigs", [])
    mine = next((a for a in all_ if a["service"] == "cloudkms.googleapis.com"), None)
    if mine is None:
        mine = {"service": "cloudkms.googleapis.com"}
        all_.append(mine)
    mine.setdefault("auditLogConfigs", []).extend({"logType": t} for t in sorted(missing))
    json.dump(p, open(sys.argv[1], "w"))
sys.exit(1 if missing or any(l.get("exemptedMembers") for l in rows) else 0)' "$@"; }
  T=$(mktemp); trap 'rm -f "$E" "$T"' EXIT
  gcloud projects get-iam-policy "$PROJECT" --format=json > "$T" && [ -s "$T" ] || { echo "Couldn't read the project's IAM policy, so the audit log wasn't changed." >&2; exit 1; }
  if ! logged "$T" add; then
    g projects set-iam-policy "$PROJECT" "$T"
    gcloud projects get-iam-policy "$PROJECT" --format=json > "$T"
    logged "$T" || { echo "The audit log of Cloud KMS isn't on for every use of a key (Data Read and Data Write, nobody exempted)." >&2; exit 1; }
  fi
fi
# What the operator needs to launch your bot (and what your policy pins):
echo "BUNDLE=$BUNDLE"
echo "KMS_KEY=$KMS_KEY"
echo "WIP=$WIP"
