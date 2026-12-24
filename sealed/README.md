# sealed/: the author's kit for verified bots (pilot)

A **verified** bot is one the arena runs itself, sandboxed, with a signed transcript of every game.
**Sealing** is how a closed-source bot gets verified without the arena being able to read it:
you encrypt the bot to a key in your own Google Cloud project. Your key is released only to a VM in
Google Cloud Confidential Space that runs this loader, at a digest you pinned, and that was told to
run exactly your bundle. The loader **sandboxes** the bot (no network, no files), plays one game,
and signs every decision so anyone can **verify** the moves came from your committed bot.

How it works, what you trust and what isn't built yet: [docs/verified-bots.md](../docs/verified-bots.md).
How it fits into the arena: [docs/submitting.md](../docs/submitting.md#getting-verified).

**Status: a pilot.** So far only the operator's own bots have been sealed (FlakBot 53, the arena's
own, on 2026-12-08), and the arena doesn't schedule verified games yet. The loader has had one
security audit; the open items are in
[docs/verified-bots.md](../docs/verified-bots.md#not-built-yet).

## The current loader

    sha256:386ac1282e5f4dfc3517615a9ea88d0fa962621f7a1c5a5f0e66ff54fad2b6ef

That is the digest `./build-loader.sh local` prints for this tree, and the newest entry in
[`LOADERS`](LOADERS), the list of approved loaders. Don't take it from here: rebuild it and pin
what you get.

## What's here

| Path | What |
|---|---|
| `loader/main.go` | The loader. It exchanges the VM's attestation token for your key through your workload identity provider, reads and decrypts your bundle, makes a seat key that Google's attestation binds to your bundle's commitment, the game and the seat, runs the bot, and serves the referee one game: `POST /act`, `GET /attestation`, `GET /health`, `POST /finish` (returns the signed transcript and exits). Go standard library only |
| `loader/sandbox.go` | The bot's sandbox: an unprivileged user, a read-only root with only a C runtime, new user/network/PID/IPC/UTS/mount namespaces, a seccomp filter with no sockets, stdin/stdout as its only channel |
| `loader/Dockerfile` | The image. Bases and the Go toolchain pinned by digest; the Confidential Space launch policy (the operator may set only `BUNDLE`, `KMS_KEY`, `WIP`, `REFEREE_IP`, `GAME_ID`, `SEAT`, not the command) |
| `transcript/` | The evidence format shared by the loader and `verify`: the commitment, the seat nonce, the hash chain, the final signature, and the strict reply schema (`ValidAction`) with its tests |
| `seal/` | Packs your bot, its env file and a random salt, encrypts them (AES-256-GCM) under a fresh data key, and has your KMS key wrap that key. Prints the commitment and the ciphertext's SHA-256 to publish |
| `verify/` | Checks a seat's signed transcript: Google's signature on the seat token, its claims, the loader digest, the nonce, the commitment, every chain link and signature, and optionally every observation's hash |
| `owner-setup.sh` | Sets up your side in your project: key, bucket, one pool and provider whose attribute condition is your key-release policy, the grants, and KMS audit logs. Rerun it to move to a new loader digest |
| [`LOADERS`](LOADERS) | The approved loader digests, each with the commit it builds from, the date and a one-line changelog. `verify` and the registry check accept only these (see [Approved loaders](#approved-loaders)) |
| `build-loader.sh` | The reproducible build: `local` (Docker) or `cloud` (Cloud Build into your own Artifact Registry). Prints the digest |
| [`CONTRACT.md`](CONTRACT.md) | The bot contract, `bot stdio`: observations, the action schema, time limits, the sandbox |

You need Go 1.24 or later for `seal` and `verify`, Docker with buildx for the build, and `gcloud`.

## Step by step

The full walk-through, with every clause of the policy explained, is
[docs/verified-bots.md, Sealing, step by step](../docs/verified-bots.md#sealing-step-by-step). In short:

**1. Build your bot** as one static Linux x86-64 executable that speaks `bot stdio`
([CONTRACT.md](CONTRACT.md)). Test it with no network and an empty environment:

    printf '%s\n' "$(jq -c . request.json)" | env -i ./bot stdio

**2. Rebuild the loader** and note the digest:

    ./build-loader.sh local

The recipe: BuildKit v0.26.2 pinned by digest in a `docker-container` builder, linux/amd64,
`SOURCE_DATE_EPOCH=0` with `rewrite-timestamp=true`, no provenance or SBOM attestations, OCI media
types, and a build context of only `go.mod`, `loader/` and `transcript/`. The Dockerfile builds
with `-trimpath -buildvcs=false -ldflags="-buildid= -s -w"`. The same source gives the same digest
on Docker on an Apple silicon Mac and on Cloud Build. Compare yours with the operator's; if they
differ, don't seal anything and say so publicly.

**3. Make your key and seal the bot**, in your own project:

    gcloud kms keyrings create sealed --location us-central1 --project PROJECT
    gcloud kms keys create my-bot-kek --keyring sealed --location us-central1 \
        --purpose encryption --project PROJECT
    TOKEN=$(gcloud auth print-access-token) go run ./seal \
        -key projects/PROJECT/locations/us-central1/keyRings/sealed/cryptoKeys/my-bot-kek \
        -bot ./bot -env bot.env -out my-bot

It writes `my-bot.enc` and `my-bot.dek` (upload both), `my-bot.salt` (**keep it private**: with it
you can later open the commitment to a judge), and prints the **commitment** and the
**ciphertext SHA-256** to publish.

**4. Set up your project and upload**:

    PROJECT=PROJECT RING=sealed KEY=my-bot-kek POOL=my-bot-pool PROVIDER=my-bot \
    BUNDLE=gs://BUCKET/my-bot DIGEST=sha256:... \
    OPERATOR_PROJECT=... OPERATOR_SA=... ./owner-setup.sh
    gcloud storage cp my-bot.enc my-bot.dek gs://BUCKET/

`OPERATOR_PROJECT` and `OPERATOR_SA` (the project the bot VMs run in and their service account)
come from the arena's operator. The script prints `BUNDLE`, `KMS_KEY` and `WIP`, which the operator
needs to launch your bot. One pool per sealed bot: the grants go to every identity in the pool.
Then check the key's and the bucket's IAM policies: only your pool should be able to use them.

**5. Register** the commitment, the ciphertext SHA-256 and the loader digest you pinned in a
`verified` object on your `hosted` entry in `bots.json`
([docs/submitting.md](../docs/submitting.md#in-the-registry)), and give `BUNDLE`, `KMS_KEY` and
`WIP` to the maintainer directly (they don't go in the registry).

From then on the operator schedules your bot's games and launches one VM per seat per game; you
don't start games yourself ([How a verified game runs](../docs/verified-bots.md#how-a-verified-game-runs)).

**6. Check your games.** The operator is to publish each seat's transcript (not yet in the pilot):

    go run ./verify -digest sha256:... -commitment COMMITMENT transcript.json

`verify` reads [`LOADERS`](LOADERS) from this checkout (or `-loaders FILE`) and fails a transcript
whose loader isn't listed, even if it's the digest you rebuilt. To check a game under a loader you
have reviewed and rebuilt yourself but that isn't listed, add `-allow-loader sha256:...`.

And reconcile your key's audit log against the published schedule, one key release per game
([docs/verified-bots.md](../docs/verified-bots.md#4-turn-on-the-keys-audit-log-and-reconcile-it)).

## Approved loaders

The loader is pinned publicly, so that nobody, the operator included, can quietly ship a changed
loader. [`LOADERS`](LOADERS) lists every approved digest, one per line:

    DIGEST  COMMIT  DATE  CHANGELOG

the digest, the full libaw-arena commit whose `sealed/` tree builds it, the day it was approved,
and one line on what changed. `#` starts a comment. The arena launches sealed bots only under a
listed digest; `verify` fails a transcript under any other unless you pass `-allow-loader`;
`scripts/build_registry.py` refuses a `verified` entry in `bots.json` whose `loader` isn't listed;
and the Battle Lab badge will count only games under a listed digest.

The policy:

- **A new loader is a new entry.** Every change to the loader's source changes its digest. A new
  loader is a commit that adds a line to `LOADERS`, with its changelog line saying what changed and
  why; the commit's message says the same at more length. Entries aren't edited. One is removed only
  to withdraw a loader with a known flaw, and the commit says so.
- **You move your own pin, when you choose.** Your key is released only to digests your policy
  names. The operator never changes an author's pin and can't: the policy lives in your project. To
  move, review the change, rebuild, and rerun `owner-setup.sh` with `DIGEST=sha256:OLD,sha256:NEW`;
  once the operator has switched, rerun it with only the new one. Until you move, your bot keeps
  running under the old loader (or, if that one is withdrawn, sits out).
- **Trust a digest once someone outside has rebuilt it.** Being listed means the operator built
  the digest from that commit; it should also be rebuilt independently before anyone relies on it.
  The [`verified` check](../.github/workflows/verified.yml) rebuilds the loader with this recipe on
  GitHub's amd64 runners on every change and fails if the digest isn't listed: a builder the
  operator doesn't run, but still one the operator configured. Its first rebuild (2026-12-08,
  native amd64, Docker 29.4.2, buildx 0.39.1) matched the listed digest. **No one outside the project has
  rebuilt a listed digest yet.** If you do, whether or not you get the same digest, please say so
  in an issue, and we'll record it here.

## License

MIT OR Apache-2.0, like the rest of this repository.
