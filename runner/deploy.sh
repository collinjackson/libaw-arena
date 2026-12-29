#!/bin/zsh
# Deploys bot-runner (docs/hosted-modules.md) to Cloud Run as a service that holds nothing and reaches nothing:
#   - its own service account, with no roles
#   - no secrets and no volumes; its one setting is who may call it
#   - all its traffic goes into a network of its own that has no way out: no NAT, no external addresses, no Private Google
#     Access, a firewall that denies all egress, and a private DNS zone for "." so that no name resolves
#   - only CALLER (the relay's account) may call it, whatever roles others have in the project
#   PROJECT=... CALLER=serviceAccount:... runner/deploy.sh          the service, "bot-runner"
#   PROJECT=... CALLER=... runner/deploy.sh probe                   the same settings around runner/probe, "bot-runner-probe"
set -euo pipefail
P=${PROJECT:?} CALLER=${CALLER:?} R=${REGION:-us-central1} NET=bot-runner REPO=${REPO:-$R-docker.pkg.dev/$P/cloud-run-source-deploy}
HERE=${0:A:h:h} SA=bot-runner@$P.iam.gserviceaccount.com SVC=bot-runner WHAT=${1:-service}
g() { gcloud --project $P --quiet "$@" }
has() { "$@" >/dev/null 2>&1 }

has g iam service-accounts describe $SA || g iam service-accounts create bot-runner --display-name "bot-runner: no roles, on purpose"
has g compute networks describe $NET || g compute networks create $NET --subnet-mode custom
has g compute networks subnets describe $NET --region $R || g compute networks subnets create $NET --network $NET --region $R --range 10.250.0.0/26 --no-enable-private-ip-google-access
has g compute firewall-rules describe $NET-no-egress || g compute firewall-rules create $NET-no-egress --network $NET --direction EGRESS --action DENY --rules all --destination-ranges 0.0.0.0/0 --priority 0
has g dns managed-zones describe $NET-nothing || g dns managed-zones create $NET-nothing --dns-name . --visibility private --networks $NET --description "Nothing resolves in this network"

IMAGE=$REPO/bot-runner:$(git -C $HERE rev-parse --short=12 HEAD)$(git -C $HERE diff --quiet HEAD || echo -dirty-$(date +%H%M%S))
if [[ $WHAT == probe ]]; then
  RUNNER=${RUNNER:?the runner image to probe} IMAGE=$REPO/bot-runner-probe:$(date +%Y%m%d-%H%M%S) SVC=bot-runner-probe
  CTX=$(mktemp -d); cp $HERE/runner/probe/* $CTX/
  printf 'steps:\n- name: gcr.io/cloud-builders/docker\n  args: [build, --build-arg, RUNNER=%s, -t, %s, .]\nimages: [%s]\n' $RUNNER $IMAGE $IMAGE > $CTX/cloudbuild.yaml
else
  CTX=$(mktemp -d); git -C $HERE ls-files -co --exclude-standard -z | (cd $HERE && xargs -0 tar cf - ) | tar xf - -C $CTX
  printf 'steps:\n- name: gcr.io/cloud-builders/docker\n  env: [DOCKER_BUILDKIT=1]\n  args: [build, -f, runner/Dockerfile, --progress, plain, -t, %s, .]\nimages: [%s]\ntimeout: 2400s\noptions: {machineType: E2_HIGHCPU_8}\n' $IMAGE $IMAGE > $CTX/cloudbuild.yaml
fi
g builds submit $CTX --region $R --config $CTX/cloudbuild.yaml --suppress-logs > /dev/null; rm -rf $CTX
ENVS=(--set-env-vars "ONLY=${ONLY-${CALLER#*:}}"); [[ $WHAT == probe ]] && ENVS=(--set-env-vars "${PROBE_ENV:-X=1}")
g run deploy $SVC --region $R --image $IMAGE --service-account $SA --no-allow-unauthenticated --execution-environment gen1 \
  --network $NET --subnet $NET --vpc-egress all-traffic --ingress all \
  --min-instances 0 --max-instances 2 --concurrency 1 --cpu 1 --memory 1Gi --timeout 660 --cpu-throttling $ENVS
g run services add-iam-policy-binding $SVC --region $R --member $CALLER --role roles/run.invoker > /dev/null
echo $IMAGE; g run services describe $SVC --region $R --format 'value(status.url)'
