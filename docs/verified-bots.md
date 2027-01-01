# Verified bots (pilot)

**Status: a pilot.** The first rated event, [Arena ratings (pilot)](seasons.md#arena-ratings-pilot), runs
verified seats this way. The loader, the `seal` and `verify` tools,
`owner-setup.sh` and the reproducible build recipe are in [sealed/](../sealed/), with a
[README for authors](../sealed/README.md). The current loader digest is:

    sha256:d148a2d150e2a7fca0b1de2ac03afb1776615e71582086103870867224a81601

It is the newest of the approved loaders in [sealed/LOADERS](../sealed/LOADERS) (see
[Approved loaders and updates](#approved-loaders-and-updates)). CI rebuilds the loader and checks
its digest against that list on every change
([`verified`](../.github/workflows/verified.yml)). Rebuild it yourself
(`sealed/build-loader.sh local`) and pin the digest you get. So far only the
operator's own bots have been sealed. The loader has had one security audit, and the items
under [Not built yet](#not-built-yet) are still open: weigh them before you seal a bot you need to
keep secret.

A **verified** bot is one the arena runs itself, sandboxed, with a signed transcript of every
game. Verification has three parts, each done by someone different:

- **Seal** (the bot's author): keep the bot private from the operator. The author encrypts the bot
  to a key in their own Google Cloud project, released only to a VM in
  [Confidential Space](https://cloud.google.com/confidential-computing/confidential-space/docs/confidential-space-overview)
  that runs one published loader image and was told to run exactly that author's bundle.
  [Sealing, step by step](#sealing-step-by-step).
- **Sandbox** (the arena): keep the bot from getting outside help. The loader runs it with no
  network but the bot API's address inside its sandbox; the referee is its only contact. [Sandboxing](#sandboxing).
- **Verify** (anyone): the loader signs every decision, bound by Google's attestation to the
  author's commitment, the game and the seat, so anyone can check a game's transcript afterward.
  [Verifying a game](#verifying-a-game).

**Verified** is the reward: the tier, the rankings and the "Verified" badge on Battle Lab.
Sealing is how a private bot gets verified without showing its code. (A closed bot whose author
doesn't mind the operator seeing it could in principle be sandboxed unsealed; the loader runs only
sealed bundles so far.)

Verification is the step closed bots take into the rankings ([submitting.md](submitting.md#getting-verified)):

- **Open bots** ([bot-abi.md](bot-abi.md)) publish their WebAssembly module, and anyone can
  replay their games. They are ranked as they are.
- **Closed bots** run on their owners' computers and call [Battle Lab's bot API](https://github.com/collinjackson/battle-lab/blob/main/docs/bot-api.md).
  Nobody can check their moves came from the bot alone, so their ratings there are marked unverified.
- **Verified bots** are closed bots the arena runs itself, sandboxed, at native speed (CPU only
  for now). Sealing keeps their code private: the operator can't read them. They join the official rotation and the
  rankings, with a "Verified" badge on Battle Lab. The price is trusting Google, AMD and the
  loader, as described next.
- **Proofs** ([proofs.md](proofs.md)) may come later as an optional extra: zkVM proofs of sampled
  turns, where nobody needs to be trusted, but proving is slow and neural bots aren't practical yet.

## How a verified game runs

Who does what, in order. The **author** writes the bot; the **operator** runs the arena (the
referee, the schedule and the cloud machines); **anyone** can check the result.

1. **The author builds and seals the bot.** A container image, or one static Linux binary, encrypted with `seal` under
   a key in the author's own Google Cloud project. The author keeps the salt and publishes the
   commitment. [Steps 1–2](#1-build-a-static-linux-amd64-bot).
2. **The author sets up the key's policy**, in their own project: a bucket holding the sealed
   bundle, and a workload identity provider whose condition releases the key only to a
   Confidential Space VM running the pinned loader digest, launched with exactly this bundle, in
   the operator's project, as the operator's workload service account. The author turns on the
   key's audit log. The operator gets no access. [Steps 3–4](#3-set-up-your-own-project).
3. **The author sends the maintainer** the `verified` object (commitment,
   ciphertext hash, loader digest) for the bot's `hosted` entry, plus the launch names (`BUNDLE`,
   `KMS_KEY`, `WIP`) privately. The maintainer adds the entry.
   [Step 5](#5-register-the-commitment).
4. **The operator schedules the games.** Verified games are on the operator's rotation only;
   authors never start one, and there is no way to ask for a game on demand.
   [Scheduling and limits](#scheduling-and-limits).
5. **The operator launches one throwaway VM per sealed seat per game** in Google Cloud: a
   Confidential VM with no external IP, whose network lets it reach only Google's APIs and lets
   only the referee reach it. It runs the published loader image, told the game, the seat and the
   author's bundle.
6. **Inside the VM, the loader starts the bot:**
   - Google's attestation service signs a token naming the loader digest and the launch settings;
   - the author's provider checks that token against the policy, and only then releases the key;
   - the loader decrypts the bundle in memory and starts the bot in the
     [sandbox](#sandboxing), with no network and no files;
   - it makes a fresh seat key, bound by a second attestation to the commitment, the game and the
     seat.
7. **The game.** The referee, on the operator's own machine, sends the loader one request per
   decision; the loader passes it to the bot and signs the reply into a hash chain. At the end
   the loader hands back the signed transcript and exits. The VM powers itself off, and the
   operator deletes it.
8. **The check.** Anyone runs [`verify`](#verifying-a-game) on a game's transcripts, and
   [`arena rerun`](#verifying-the-referees-record) on the game: it replays the game from the referee's record
   and checks every observation, action and state against what each seat signed. This repo's CI
   verifies every transcript published here and the referee's record of a published season game. The author
   matches the key's audit log against the schedule: one key release per scheduled game.
9. **The badge.** A bot whose games verify, under a loader listed in
   [sealed/LOADERS](../sealed/LOADERS), is ranked and gets the "Verified" badge on Battle Lab.

So yes: in step 6 the operator runs a binary it can't read, in its own cloud account.
[What the operator risks](#what-the-operator-risks) says what contains it and what is at stake.

In the pilot, steps 1–3 have been done only for the operator's own bots. Since 2026-12-08 the
arena's runner does steps 5 and 7 itself: it launches each sealed seat's VM, plays the game, keeps
and verifies the transcript with the game's record, and deletes the VM. Verified games run in a cloud project that holds nothing else (its own
network, image repository and workload service account, a billing budget and low compute and
logging quotas), with neutral names, because every transcript's seat token names the operator's
project, instance and the launch settings. The first published transcript is FlakBot 53's
2026-12-08 game in [sealed/transcripts](../sealed/transcripts), with the attestation keys it was
checked against ([In the registry](submitting.md#in-the-registry) says what the token reveals).

## The trust model

### Who you trust

- **Google**, for its Confidential Space platform, its attestation service (which signs the
  token describing the VM), Cloud KMS (which holds your key and enforces your policy), and its
  hypervisor. The pilot runs on AMD SEV without SNP. On that hardware the attestation comes from
  a virtual TPM that Google's hypervisor implements, and there is no memory integrity. In plain
  words: **your bot is hidden from the operator as long as Google's platform works as documented
  and the loader is correct. It is not hidden from Google.**
- **AMD**, for SEV memory encryption, which keeps the VM's memory unreadable to the operator and
  to other tenants on the host.
- **The published loader image**, identified by its digest. You pin that digest in your key's
  policy. Because the image builds reproducibly, you can rebuild it from the published source and
  pin the digest you got, not one anyone handed you. If the loader has a bug, your bot can leak,
  so it is small, uses only the Go standard library (the bot API for images, which gets neither the key nor the network, is Rust with a few crates), and every new version needs every owner to
  review it and update their policy.

### Approved loaders and updates

The loader is pinned publicly. [sealed/LOADERS](../sealed/LOADERS) lists every approved digest
with the libaw-arena commit it builds from, the date and a one-line changelog. The arena launches
sealed bots only under a listed loader, `verify` fails a transcript under any other unless told
otherwise with `-allow-loader`, the registry check refuses a `verified` entry naming an unlisted
loader, and the Battle Lab badge will count only games under a listed one. So a changed loader
can't be slipped in: it would have to be added to a public list, in a public commit, first.

- **A new loader means a new LOADERS entry** and a changelog note saying what changed and why.
  Listed entries aren't edited; one is removed only to withdraw a loader with a known flaw.
- **Authors re-pin their own key policies, at their own pace.** The operator never moves an
  author's pin, and can't: the policy is in the author's project. Until an author moves, their bot
  runs under the loader they pinned, or sits out if that loader is withdrawn.
- **GitHub rebuilds the loader on every push to main**, from public source with a public workflow, prints the
  digest and fails if it isn't in LOADERS. Compare the digest in a game's attestation with the one in
  the [build logs](https://github.com/collinjackson/libaw-arena/actions/workflows/verified.yml):
  that check needs no trust in the operator. You can also rebuild it yourself with
  `sealed/build-loader.sh local`.

### Who you don't trust

- **The operator** (whoever runs the arena and launches the VMs). The operator can start and stop
  the VM and choose its launch settings, but:
  - it can't get a shell or read memory: the production Confidential Space image has no shell,
    and your policy refuses the debug image;
  - it can't change the loader: any change changes the digest, and your key isn't released;
  - it can't point the genuine loader at its own bundle and use that to read yours: your policy
    pins the bundle, key and provider the loader was launched with;
  - it can't run your bot quietly: every key release is a line in your own project's audit log,
    which you reconcile against the published schedule.
- **Other owners and players.** Their bots run in the same sandbox as yours. A bot can't read the
  VM's attestation token or open a network connection, so it can't present that token to your
  provider. Even if it could, the token names the other owner's bundle and fails your policy.

### What is protected, and what isn't

The pilot's first version was audited on 2026-12-06
([the audit](https://gist.github.com/collinjackson/e65d5ca0e0ac04bbbfa92bcbdb2d5547)). Its two
critical findings were that any bundle the loader ran could steal any other owner's bot (finding
1), and that a bot could phone home through Google's APIs so a human could pick its moves
(finding 2). Both were confirmed on real Confidential Space VMs before the fix and blocked after it,
using a hostile bundle that tried every channel the audit named.

**Protected in the pilot:**

| What | How | Audit finding |
|---|---|---|
| Your bot's code, from the operator and other owners | Key released only to the pinned loader running your bundle; bot sandboxed with no token and no network | 1, 2 |
| No human or outside engine behind a bot, except by signals through the board (collusion, below) | The bot can reach only the bot API in its own sandbox | 2 |
| The bot that played is the one you registered | Salted commitment, a seat key bound to it by Google's attestation, a signed hash chain over every decision | 3, 11 |
| The referee sent your bot only its own view, and played the moves it signed | Canonical observations, recomputed from the game's record by a public check and compared with the hashes your bot signed; every action and state replayed | 6 |
| The operator can't query your bot without limit | One game per launch, strict sequence, decision cap, audit log of key releases | 4 |
| The loader is the published source | Reproducible build: independent builds give the same digest | 5 |
| Replies carry a move and nothing else | Strict reply schema with size bounds; the bot can't write to the loader's log | 12 |

**Not protected, or not yet:**

- **Google.** See above. Moving to Intel TDX, whose attestation is signed by the CPU and which
  has memory integrity, is planned but not built (audit finding 7).
- **Physical or hypervisor attacks combined with a hardware flaw** (the published attacks on SEV
  and its successors mostly need host privilege or physical access).
- **The referee's inputs in games before canonical observations.** A game whose record says
  `"obs": "pre-canonical"` (the Arena rated pilot's first sealed games) was played before the format existed:
  `arena rerun` checks its moves, states and signatures but can't recompute what the bot was sent
  ([Pre-canonical games](observations.md#pre-canonical-games)). Treat every request as hostile
  input, too: a parser or memory-safety bug in your bot lets the operator run code inside the VM,
  with your plaintext in reach, and the check only shows afterward that the bytes were wrong.
- **Imitation.** Rated games are public, so anyone can learn from your bot's moves. That's true
  of every kind of entry, zk included.
- **Timing.** The loader logs how long each decision took, and the referee sees it. That reveals a
  little about how hard the bot searched.
- **Collusion through the board.** An opponent's moves are inputs, so a confederate in the other
  seat could signal with a prearranged pattern. Sybil accounts and thrown games are outside this
  design too.
- **Selective aborts.** The operator can kill a VM mid-game, or launch the same game twice and keep the
  one it likes: each launch gives a valid transcript. Until the forfeit and recovery rules below exist,
  that is a lever (finding 9). Every launch and its instance name should be published.

### The operator as referee

The operator also runs the referee: libaw's engine applies the rules and the luck, and sends each
bot its view. That part is trusted **only as far as the public can check it**, and that check
is built: anyone can verify a game from the referee's published record (its start, seed and
moves), recompute every observation each verified bot should have seen
([canonical observations](observations.md)), hash it, and compare it with the hash in that bot's
signed transcript. A referee that sent anything else, or played a move the bot didn't sign, or
rolled other dice, is caught at the first move where it did ([Verifying the referee's record](#verifying-the-referees-record)).

## Sandboxing

What the arena does, so that a bot's moves come from the bot alone. The loader starts the bot
once per game and talks to it only through pipes. The bot runs:

- with **nothing to reach but the bot API**: its own network namespace has a loopback and no other interface, and the
  arena's bot API answers there, inside the loader's sandbox. A system-call filter allows TCP over IPv4 and refuses
  every other kind of socket. It can't reach the metadata server, Google's APIs, the referee or a human;
- with **only its own files**: a read-only copy, in memory, of the image its author sealed, a small `/tmp`, and a few
  fixed files in `/proc`. A bot that is a single program gets less: no sockets at all and only a C runtime;
- as an unprivileged user in its own PID, IPC, UTS and mount namespaces, with only its bundle's
  environment, stdin and stdout, and stderr discarded;
- on **the loader's clock**: the transcript signs how long the bot took for each decision
  ([The clock](../sealed/CONTRACT.md#the-clock));
- for **one game per launch**: the game and seat are fixed when the VM starts, and the VM is gone
  after the game.

The bot speaks **`bot stdio`**: the referee's request on stdin, one JSON line per decision, and
one action per line on stdout. [sealed/CONTRACT.md](../sealed/CONTRACT.md) has the observation
format, the strict action schema (a move gives either its `path` or, as a shortcut, only `to`),
the time limits and the sandbox; `sealed/loader/sandbox.go` is the sandbox as code.

## What the operator risks

The other side of sealing: **the operator runs an author's opaque native binary** on its own cloud
account. It can't read the code, so it can't review it. It doesn't rely on the sandbox alone.
The layers, from the inside out:

1. **The sandbox** ([above](#sandboxing)): its own namespaces, a loopback with only the bot API, no files but its
   own, a system-call filter and an unprivileged user that nothing else in the VM shares.
2. **A throwaway VM** per seat per game, with no external IP, that holds nothing but the loader,
   this one bot and its own attestation token. Confidential Space has no shell and no SSH.
3. **The network**: the VM's own network, where the firewall allows traffic out only to Google's
   APIs (through private access, with no route to the internet) and in only from the referee, on
   one port. The bot itself has no way to that network, so this matters only after an escape.
4. **A minimal service account** for the VM: enough to get an attestation, pull the loader image
   and write the loader's log. Nothing else in the operator's account.
5. **Time limits**: 150 seconds a reply, at most 4000 decisions, the game ended after 90
   minutes without a request from the referee or 4 hours in all, signed, and then the loader's exit. The launcher powers the VM off when the loader
   exits, and the VM is created with a maximum run time (about 5 hours) after which Google
   deletes it, whatever runs inside.
6. **Per-author caps** on games a day, and a cap on VMs at once ([below](#scheduling-and-limits)),
   once the arena schedules verified games.

**If the sandbox is escaped** (a Linux kernel bug, say), the attacker has root in one VM, and
that is the ceiling:

- a few vCPUs for at most the VM's maximum run time, well under a dollar of compute;
- that VM's attestation token, which only the author's own key policy accepts, so it opens
  nothing but the attacker's own bot. Other authors' keys are never released to this VM;
- the VM's service account, which can write logs and read the public loader image;
- a cloud project that holds only verified games: no other workload, data or grant to reach, at
  most 8 vCPUs running in it at once, and no roles for the default service accounts;
- Google's APIs and nothing else on the network. No other machine of the operator's is
  reachable; the referee opens connections to the VM, never the reverse, and treats every reply
  as hostile input.

What an escape *would* break is the game itself: with Google's APIs reachable, the bot could talk
to a storage bucket of its own, and so to a human. That game's result can't be trusted, and the
escape is the bug to fix. Log writes are the one billable thing the service account can do, so
the project keeps only the launcher's, the build's and the audit logs (anything else is dropped
before it's billed), caps log writes at 1 MB a minute, under the free allowance, and has a
billing budget that alerts the operator at half, 90% and all of $10 a month.

**Why a miner gains nothing.** Suppose someone seals a bitcoin miner as a bot. It has no network,
so it can't reach a mining pool or get fresh work; a job built into the binary goes stale within
minutes. Spending the CPU on hashes means missing the event's time per decision, and after 150
seconds the loader kills it and its game ends. The VM is gone after the game. And CPU mining
earns next to nothing against ASICs anyway.

**The covert channel through moves.** A bot can choose among equally good actions to encode bits
for someone reading the public game, a few bits a decision, a few hundred bytes a game. This
channel can't be closed without constraining which moves a bot may play, so it is assumed open:

- **Outbound only.** It could leak a found hash, but with no inbound channel a miner never gets
  work worth finishing.
- **Nothing secret may be readable inside the sandbox.** That is why the sandbox holds only the
  bot itself and the public API program: no token and no keys. A bot can leak only what it already is.
- **The inbound direction is closed.** The operator chooses every byte the bot sees, so no human or
  outside engine can tell it what to play. That is the direction that matters for "played by
  itself".

**Still open:**

- **Outside rebuilds** of the loader ([Approved loaders](#approved-loaders-and-updates)). The
  layers above assume the loader is the published one; so far only the operator and CI have
  rebuilt it.

## Scheduling and limits

The arena's runner enforces these since 2026-12-08, before it launches any sealed seat:

- **The operator's rotation only.** Verified games are scheduled by the arena, published ahead,
  and played on its machines. An author can't start a game, choose an opponent or ask for one on
  demand. Every game is one key release in the author's audit log, so the schedule is also what
  the author reconciles against.
- **A per-author daily cap** on verified games, across all of an author's bots.
- **A cap on concurrent VMs** for verified games, across all authors. A game that would go over
  it waits.
- **One VM per sealed seat per game, deleted after it.** The launcher only powers a VM off when the
  loader exits; the runner deletes it, and each VM also has a hard maximum run time.
- **Ranked only if verified.** A game counts in the rankings only if every sealed seat's
  transcript passes `verify` (against [sealed/LOADERS](../sealed/LOADERS) and the registered
  commitment) and isn't empty.

Together with the VM's maximum run time, these bound what any one author, or all of them, can cost
the operator.

A rated season ([seasons.md](seasons.md)) is the rotation at its most explicit: its whole schedule
is published before the first game, its daily cap covers that schedule, and its `results.json`
lists every launch, rescheduled attempts included, for the author to reconcile against their key's
audit log. Season games run on on-demand VMs, each on the season's standard machine.

## Sealing, step by step

**[`sealed/author`](../sealed/README.md#seal-your-bot) does all of this with one command.** These are the
steps it takes, for anyone who wants to read or do them by hand.

The examples use `gcloud`. Every `<...>` is a placeholder. Your own names and the operator's are
not secrets: they appear in launch settings, in logs and in published attestation tokens. Your
policy protects you, not their obscurity.

From the operator you need:

- `<OPERATOR_PROJECT>`: the project the bot VMs run in;
- `<OPERATOR_WORKLOAD_SA>`: the service account those VMs run as;
- the loader digest for the event. Rebuild the loader from [sealed/](../sealed/) and check you get
  the same digest.

### 1. Build a static Linux amd64 bot

Build one executable for `x86_64-unknown-linux-*`, statically linked so it needs nothing from the
runtime tree. For example:

    # Rust
    cargo build --release --target x86_64-unknown-linux-musl
    # Go
    CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -o bot .

Test it locally the way the loader runs it:

    printf '%s\n' "$(jq -c . request.json)" | env -i ./bot stdio

with no network (for example inside `unshare -rn` on Linux). It should print one action line and
wait for the next request.

### 2. Seal it

Do this, and everything in step 3, in **your own** Google Cloud project. First make the key:

    gcloud kms keyrings create <RING> --location <LOCATION> --project <OWNER_PROJECT>
    gcloud kms keys create <KEY> --keyring <RING> --location <LOCATION> \
        --purpose encryption --project <OWNER_PROJECT>

The `seal` tool ([sealed/seal](../sealed/seal)) takes your bot, an optional env file (`KEY=VALUE`
lines that become its whole environment) and that key. In `sealed/`:

    TOKEN=$(gcloud auth print-access-token) go run ./seal \
        -key projects/<OWNER_PROJECT>/locations/<LOCATION>/keyRings/<RING>/cryptoKeys/<KEY> \
        -bot ./bot -env bot.env -out <PREFIX>

It packs the bot, the env file and 32 fresh random bytes (the salt) into an archive, encrypts the
archive under a new AES-256-GCM data key, and has KMS wrap the data key. It writes:

- `<PREFIX>.enc`, the encrypted bundle, and `<PREFIX>.dek`, the wrapped data key: upload both;
- `<PREFIX>.salt`: **keep it private.** With it you can later open your commitment to a judge;
- and it prints two values to publish: the **commitment**, a SHA-256 hash over the salt, the
  bot's hash and the env file's hash, and the **SHA-256 of `<PREFIX>.enc`**.

The salt means nobody can confirm a guess at your bot by hashing candidates. A new commitment is a
new version, which plays placement games again ([sealed/README.md](../sealed/README.md#seal-your-bot)).

### 3. Set up your own project

Do all of this in **your** project, not the operator's. Grant the operator nothing.
[sealed/owner-setup.sh](../sealed/owner-setup.sh) does this step and the next one (key, bucket,
pool, provider, grants and audit logs); the commands below are what it runs.

**The bucket:**

    gcloud storage buckets create gs://<BUCKET> --location <LOCATION> \
        --uniform-bucket-level-access --public-access-prevention --project <OWNER_PROJECT>
    gcloud storage cp <PREFIX>.enc <PREFIX>.dek gs://<BUCKET>/

**One key, bucket, workload identity pool and provider for each version of a sealed bot.** The grants below go to every identity
in the pool, so a pool must never serve two bots.

    gcloud iam workload-identity-pools create <POOL> --location global --project <OWNER_PROJECT>

The provider's attribute condition is your key-release policy. Google's token service refuses to
issue any credential, for the key or the bucket, unless every clause holds:

```
assertion.swname == 'CONFIDENTIAL_SPACE'
 && 'STABLE' in assertion.submods.confidential_space.support_attributes
 && int(assertion.swversion[0]) >= <MIN_SWVERSION>
 && assertion.dbgstat == 'disabled-since-boot'
 && assertion.secboot == true
 && assertion.hwmodel == 'GCP_AMD_SEV'
 && assertion.submods.container.image_digest in ['<LOADER_DIGEST>']
 && assertion.submods.container.restart_policy == 'Never'
 && assertion.submods.container.env.BUNDLE == 'gs://<BUCKET>/<PREFIX>'
 && assertion.submods.container.env.KMS_KEY == 'projects/<OWNER_PROJECT>/locations/<LOCATION>/keyRings/<RING>/cryptoKeys/<KEY>'
 && assertion.submods.container.env.WIP == '//iam.googleapis.com/projects/<OWNER_PROJECT_NUMBER>/locations/global/workloadIdentityPools/<POOL>/providers/<PROVIDER>'
 && assertion.submods.gce.project_id == '<OPERATOR_PROJECT>'
 && '<OPERATOR_WORKLOAD_SA>' in assertion.google_service_accounts
```

| Clause | Why | Tested in the pilot |
|---|---|---|
| `swname`, `STABLE` | A production Confidential Space image that Google still supports | accepted |
| `swversion >= <MIN_SWVERSION>` | A floor on the Confidential Space image version. Use the current one (261100 in December 2026) and raise it when Google ships a security fix | accepted |
| `dbgstat` | Not the debug image, which has a shell | accepted |
| `secboot` | Secure boot on | accepted |
| `hwmodel == 'GCP_AMD_SEV'` | Only the hardware that has been tested. Add TDX when it has been | accepted |
| `image_digest` | Exactly the loader you rebuilt. During a loader update, list the old and new digests, then drop the old one | **refused** an image one label different |
| `restart_policy == 'Never'` | One key release is one process lifetime: a crash can't relaunch the bot for more queries | accepted |
| `env.BUNDLE` | **The decisive clause.** Without it, any bundle the genuine loader runs, another owner's or the operator's, could present its token to your provider. This was the audit's critical finding | **refused** the genuine loader launched with another bundle and your key and provider |
| `env.KMS_KEY`, `env.WIP` | The loader uses exactly your key and your provider | accepted |
| `gce.project_id`, service account | Only the operator's project and workload identity can launch it, so a stranger can't run the public loader against your key | accepted |

`env` is the container's effective environment. The loader's launch policy lets the operator set
only `BUNDLE`, `KMS_KEY`, `WIP`, `REFEREE_IP`, `GAME_ID` and `SEAT`, and not the command.

Write the condition to `condition.txt` and create the provider:

    gcloud iam workload-identity-pools providers create-oidc <PROVIDER> \
        --workload-identity-pool <POOL> --location global --project <OWNER_PROJECT> \
        --issuer-uri https://confidentialcomputing.googleapis.com/ \
        --allowed-audiences https://sts.googleapis.com \
        --attribute-mapping google.subject=assertion.sub \
        --attribute-condition "$(cat condition.txt)"

(`update-oidc` with the same flags changes it later.)

**Grant the pool, and nobody else, access to the key and the bundle:**

    MEMBER=principalSet://iam.googleapis.com/projects/<OWNER_PROJECT_NUMBER>/locations/global/workloadIdentityPools/<POOL>/*
    gcloud kms keys add-iam-policy-binding <KEY> --keyring <RING> --location <LOCATION> \
        --project <OWNER_PROJECT> --member "$MEMBER" --role roles/cloudkms.cryptoKeyDecrypter
    gcloud storage buckets add-iam-policy-binding gs://<BUCKET> \
        --member "$MEMBER" --role roles/storage.objectViewer

Check the bucket and key IAM policies afterward: nothing else should be able to read the bundle or
use the key, and in particular nothing belonging to the operator.

### 4. Turn on the key's audit log, and reconcile it

Cloud KMS doesn't log decryptions by default. Turn on its data-access audit logs in your project:

    gcloud projects get-iam-policy <OWNER_PROJECT> --format json > policy.json
    # add to policy.json:
    #   "auditConfigs": [{"service": "cloudkms.googleapis.com",
    #     "auditLogConfigs": [{"logType": "DATA_READ"}, {"logType": "DATA_WRITE"}]}]
    gcloud projects set-iam-policy <OWNER_PROJECT> policy.json

Each key release is then a `Decrypt` entry whose principal names the attested VM, and the operator
can't suppress it. List them:

    gcloud logging read --project <OWNER_PROJECT> \
      'logName="projects/<OWNER_PROJECT>/logs/cloudaudit.googleapis.com%2Fdata_access"
       AND protoPayload.serviceName="cloudkms.googleapis.com"
       AND protoPayload.methodName="Decrypt"' \
      --format 'table(timestamp, protoPayload.resourceName.basename(), protoPayload.authenticationInfo.principalSubject)'

**Reconcile them against the published schedule: one release per scheduled game.** One launch
serves one game, so any extra release is an extra launch, which the operator must account for. An
unexplained release means someone ran your bot outside a scheduled game. Raise it publicly.

You can disable the key or change the policy at any time. Expect a game whose key release fails to
count as your forfeit.

### 5. Register the commitment

Send the maintainer a `verified` object for your `hosted` entry in `bots.json`, with the **commitment** and the
**ciphertext SHA-256** that `seal` printed, the **loader digest** you pinned and the date
([submitting.md, In the registry](submitting.md#in-the-registry)). Give `BUNDLE`, `KMS_KEY` and
`WIP`, which the operator needs to launch your bot, to the maintainer directly too. They aren't
secrets, but they don't go in the registry.

A bot that only runs sealed, with no server of its own, can leave `endpoint` and `protocol` out
of its entry ([submitting.md](submitting.md#in-the-registry)).

The commitment is fixed for the entry. Don't overwrite the bundle: a different bundle gives a
different commitment, and its games won't verify against your entry.

## Verifying a game

Before a game the referee fetches the seat's **attestation**: a token from Google, with an audience
of the ladder's own (so it can't be exchanged for any owner's key), whose nonce is a hash of the
seat's fresh public key, the bundle's commitment, the game and the seat. It is Google's signed
statement that the pinned loader, running that bundle for that game and seat, holds that key.

During the game the loader signs every decision with that key, and each signature extends a hash
chain over the decision's index, the hash of the observation and the exact action bytes. At the
end it signs the chain's head, the number of decisions and why the game ended, so a transcript
can't be cut short. Then it hands the referee the transcript and exits.

The operator publishes each seat's transcript with the game; so far that's
[sealed/transcripts](../sealed/transcripts) (`NAME.json`, with `NAME.jwks.json`, Google's keys at
the time, for checking it after they rotate). Check one with `verify`
([sealed/verify](../sealed/verify)). In `sealed/`:

    go run ./verify -digest <LOADER_DIGEST> -commitment <COMMITMENT> \
        [-obs observations.jsonl] [-jwks jwks.json] transcript.json

It checks:

- that the loader digest is approved in [sealed/LOADERS](../sealed/LOADERS) (read from your
  checkout, or `-loaders FILE`; `-allow-loader sha256:...` accepts one more you have reviewed and
  rebuilt yourself);
- Google's signature on the seat token, against the attestation service's published keys (they
  rotate, so `-jwks` takes a saved copy for old games);
- the token's claims: Confidential Space, debug off, secure boot, a supported image, restart
  policy `Never`, your loader digest, and launch settings naming this game and seat;
- that the nonce is the hash of the transcript's public key, your commitment, the game and the
  seat;
- every entry's index, chain link and signature, and that each action is in the strict schema;
- the final signature over the head, the count and the summary: the end reason and, if the bot gave no answer, the
  hash of that position ([sealed/CONTRACT.md](../sealed/CONTRACT.md#the-summary));
- with `-obs`, a file of the referee's request bodies one per line, that each observation hashes
  to what the bot signed.

Changing one byte of one action makes it fail.

<a id="rerunning-a-game"></a>

### Verifying the referee's record

`verify` shows which bot signed each decision. `arena rerun` shows the referee was honest about
the rest: it replays the game on libaw from the referee's record and, at every move,

- for a verified seat's decision, recomputes the [canonical observation](observations.md) the
  seat should have been sent, from the true state and the seat alone, and checks its SHA-256
  against the one the seat signed; checks that the action applied is the one the seat signed, or
  that a strike replaced a reply that wasn't a legal action;
- checks the action is legal for the seat to move, on what it could see;
- applies it with the game's dice and checks the state hash the record commits to.

At the end it checks the result, the final state and that every signed decision was used, and it
runs `sealed/verify` on each transcript for the signatures and their binding to the commitment,
the game and the seat. The report names the first divergence. Build it (Rust, from this repo) and
run it from the checkout, with Go installed for `verify`:

    cargo build --release --bin arena
    ./target/release/arena rerun RECORD.json --transcript SEAT=TRANSCRIPT.json \
        [--jwks JWKS.json] [--digest sha256:<LOADER_DIGEST>] [--commitment <COMMITMENT>]

A season's records sit beside its transcripts (`arena-season/N/records/GAME.json`), and
`scripts/season.py rerun seasons/N [--only I,...]` fetches every game with a verified seat (its
record, transcripts and saved keys, each transcript checked against the sha256 in
`results.json`) and verifies it. For example, the rated pilot's first game:

    B=https://battle-lab-yhdhzp5hlq-uc.a.run.app/arena-season/0
    curl -sO $B/records/9000000001.json -sO $B/transcripts/9000000001-1.json -sO $B/transcripts/9000000001.jwks.json
    ./target/release/arena rerun 9000000001.json --transcript 1=9000000001-1.json --jwks 9000000001.jwks.json

**Everyday ranked games.** The Arena's ranked games with a verified bot, outside a season, are
published the same way once the operator's own checks of the game have passed: beside
the seasons, under `arena-season/ranked/`. Its `results.json` lists every such game, each with its
seats, result and the libaw commit that played it, and either its record, transcripts (with each
one's sha256) and saved keys, or why it has none (a game played before records were kept is listed
without one). To verify a game, from this checkout:

    B=https://battle-lab-yhdhzp5hlq-uc.a.run.app/arena-season/ranked
    curl -s $B/results.json | python3 -m json.tool | less       # every game, and why any isn't published
    G=1798212686
    curl -sO $B/records/$G.json -sO $B/transcripts/$G-1.json -sO $B/transcripts/$G.jwks.json
    ./target/release/arena rerun $G.json --transcript 1=$G-1.json --jwks $G.jwks.json \
        --digest sha256:386ac1282e5f4dfc3517615a9ea88d0fa962621f7a1c5a5f0e66ff54fad2b6ef \
        --commitment 22e75d92ed2e72489a494a47a980bef82ce41ed4b88e1bed5b6570510d9c4cdd

The digest and commitment are the ones in the verified bot's [bots.json](../bots.json) entry
(here FlakBot 53's); the seat number is the verified seat's, as in the index. A bot taken out of
bots.json later keeps its published games: its commitment is in each of its transcripts' seat
tokens, and `verify` prints it. It ends with
`RESULT: OK` when every check passed.

**Re-executing the open seats (`--bots`).** The checks above take an open seat's moves from the
record and check only that they're legal. With `--bots`, the check also runs each open seat's
module again, in the same sandbox and on the same fuel as the referee
([bot-abi.md](bot-abi.md#determinism)), at every one of that seat's decisions (all but the
referee's forced ends of turn), on the seat's view, and checks it picks the action the record
applied; a fault (out of fuel, a trap, a pick outside the list) must be the end of its turn. Open
bots are deterministic, so this checks the open seats' moves themselves. Give each open seat its
module, pinned by sha256:

    ./target/release/arena rerun RECORD.json --transcript SEAT=TRANSCRIPT.json ... \
        --bots --bot SEAT=MODULE.wasm@SHA256 [--fuel N]

`scripts/season.py rerun seasons/N --bots` does it for a whole season: it takes each open seat's
sha256 from `results.json` and finds the module with exactly those bytes, either in the season's
own `seasons/N/modules/SHA256.wasm` (this repo's example bots, as the season built them; their
builds embed the build directory's path, so a rebuild elsewhere gives other bytes) or as the
bots.json entry pinned to that sha256, downloaded from its repo's release at its commit. Every
module is checked against the pin before it plays. `--fuel` is the budget per decision
(2,000,000,000 unless the season says otherwise). Verified (sealed) seats are checked exactly as
before: native bots on a clock don't replay, so their transcripts are what's checked.

Exit status 0 means every check passed; 1, one failed; 3, the replay passed but the signatures
weren't checked (`--no-signatures`, or no Go). `--verify BIN` uses a `verify` you built. State
hashes are libaw's, and a newer libaw can hash a state differently. If an old game fails for that, build the tool with
the libaw that its record names (`libaw`), or, if it names none, the one this repo pinned on the day it was played:

    cargo update -p libaw --precise COMMIT && cargo build --release --bin arena

The formats, and what a pre-canonical game leaves unchecked, are in [observations.md](observations.md).

## Not built yet

The pilot has fixed the audit's critical and high findings, finding 6 (canonical observations and
the public check, [above](#verifying-the-referees-record)) included since 2026-12-13. These remain; the rated pilot
runs with them as [pilot caveats](seasons.md#pilot-caveats):

- **Intel TDX** (finding 7): an attestation signed by the CPU, and memory integrity. The policy
  admits only plain SEV until TDX is tested.
- **The Spot policy and recovery** (finding 9): done for rated games. Season games run on
  on-demand VMs, and the recovery and forfeit rules for crashes, key outages, startup failures and
  timeouts are written in [seasons.md](seasons.md#when-a-game-dies). The simple version runs: a
  game that dies is voided and rescheduled once from the start, and every void is listed with its
  reason. Replaying a dead game from its signed transcript into a fresh VM still needs bots that
  repeat their moves and a referee that resumes. The exhibition's own verified games still run on
  Spot VMs.
- **Node budgets and determinism** (finding 8): optional, later. Fairness doesn't need them: every
  seat of a season gets the same machine type and the same time per move, written in the season's
  rules and in each game's record, so a rating means strength on the standard machine at the
  standard time control, as on a chess engine rating list. A fixed amount of work per decision,
  seeded, would add exact replays (and so resuming a dead game from its transcript, and spot checks
  by re-execution), and may come later as an option.
- **Other BuildKit versions.** Docker on an Apple silicon Mac (amd64 under emulation), Cloud
  Build and GitHub's ubuntu runner (native amd64, Docker 29.4.2, buildx 0.39.1, with the pinned
  BuildKit; the `verified` check, on every push to main) give the same digest. Other BuildKit versions are
  untested (the pin is part of the recipe because layer compression could differ).
- **The operator's side** ([What the operator risks](#what-the-operator-risks)): the schedule
  with its per-author and concurrency caps
  ([Scheduling and limits](#scheduling-and-limits)).
- **Also open:** the operator serving its own copy of your ciphertext (today the loader reads your
  bucket); the referee refusing a seat whose attestation doesn't match the entry, automatically,
  before the game; refused-launch tests for each remaining clause; a strict schema for requests,
  not just replies; and a GPU tier.

What the pilot did establish: key release gated on an attested image works, and a one-label
change to the image is refused; the genuine loader launched with another owner's bundle is refused;
a hostile bundle got nowhere through any channel the audit named; a reference bot played a full
game through the sandbox with a transcript that verifies; and compute overhead was a few percent,
with a game costing about a cent of VM time.

Later, a zk tier ([proofs.md](proofs.md)) can sit on top: turns sampled from a drand beacon after
the game and proven or re-executed, for disputes and for anyone who won't trust Google and AMD.
The commitment and the signed observations are meant to be the same in both.
