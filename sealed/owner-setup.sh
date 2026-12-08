#!/usr/bin/env bash
# The owner's side of a sealed bot, in the OWNER's own Google Cloud project: the KMS key, the bundle
# bucket, one workload identity pool and provider whose attribute condition is the key-release
# policy (pinned to the loader digest and to this bundle, key and provider), the grants to that
# pool and nothing else, and Cloud KMS data-access audit logs. Reruns skip what exists and update
# the policy, so rerun it with a new DIGEST to move to a new loader. README.md explains each clause.
#
#   PROJECT=my-project RING=sealed KEY=my-bot-kek POOL=my-bot-pool PROVIDER=my-bot \
#   BUNDLE=gs://my-bucket/my-bot DIGEST=sha256:... \
#   OPERATOR_PROJECT=... OPERATOR_SA=...@....iam.gserviceaccount.com ./owner-setup.sh
#
# Required:
#   PROJECT           your project (holds the key, the bucket and the pool)
#   KEY, POOL, PROVIDER   names for the key, the pool and its provider. One pool per sealed bot:
#                     the key and bucket grants go to every identity in the pool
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
# The pool, and nobody else, may use the key and read the bundle.
g kms keys add-iam-policy-binding "$KEY" --location "$REGION" --keyring "$RING" \
  --member "principalSet://iam.googleapis.com/$POOLPATH/*" --role roles/cloudkms.cryptoKeyDecrypter
g storage buckets add-iam-policy-binding "gs://$BUCKET" \
  --member "principalSet://iam.googleapis.com/$POOLPATH/*" --role roles/storage.objectViewer
# Cloud KMS data-access audit logs: every key release (Decrypt) is then a log line in your project,
# naming the attested VM, that the operator can't suppress. Reconcile them against the published
# schedule (README.md). Project-wide for the KMS service.
if [ "${AUDIT:-1}" = 1 ]; then
  T=$(mktemp); gcloud projects get-iam-policy "$PROJECT" --format=json > "$T"
  if ! grep -q cloudkms.googleapis.com "$T"; then
    python3 -I -c 'import json,sys; p=json.load(open(sys.argv[1])); p.setdefault("auditConfigs",[]).append({"service":"cloudkms.googleapis.com","auditLogConfigs":[{"logType":"DATA_READ"},{"logType":"DATA_WRITE"}]}); json.dump(p,open(sys.argv[1],"w"))' "$T"
    g projects set-iam-policy "$PROJECT" "$T"
  fi
  rm -f "$T"
fi
# What the operator needs to launch your bot (and what your policy pins):
echo "BUNDLE=$BUNDLE"
echo "KMS_KEY=$KMS_KEY"
echo "WIP=$WIP"
