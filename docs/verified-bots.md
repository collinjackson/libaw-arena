# Verified bots (pilot)

**Status: a pilot. Nothing here is a rated league yet.** The loader image, the `seal` and `verify`
tools and the reproducible build recipe described below are **to be published**: their source
will go in a public repository linked from this page (location to be published). Until then you
can read this page, but you can't rebuild the loader and check its digest yourself, and you should
not seal a bot you need to keep secret.

A verified bot is a closed-source native program that the arena's operator runs on its owner's
behalf, without being able to read it. The owner encrypts the bot to a key in the owner's own
Google Cloud project. The key is released only to a VM in
[Confidential Space](https://cloud.google.com/confidential-computing/confidential-space/docs/confidential-space-overview)
that runs one published loader image and was told to run exactly that owner's bundle. The loader
runs the bot in a sandbox with no network and no files, plays one game, and signs a transcript of
every decision that anyone can check afterward.

This is the verification step for hosted bots ([submitting.md](submitting.md#getting-verified)):

- **Open bots** ([bot-abi.md](bot-abi.md)) publish their WebAssembly module, and anyone can
  replay their games. They are ranked.
- **Hosted bots** run on their owners' servers. Nobody can check their moves came from the bot
  alone, so they play unranked games.
- **Verified bots** are hosted bots the arena runs itself, sealed, at native speed (CPU only for
  now), with the bot hidden from the operator. They join the official rotation and the rankings,
  with a badge on Battle Lab. The price is trusting Google, AMD and the loader, as described next.
- **Proofs** ([proofs.md](proofs.md)) may come later as an optional extra: zkVM proofs of sampled
  turns, where nobody needs to be trusted, but proving is slow and neural bots aren't practical yet.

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
  so it is small, uses only the Go standard library, and every new version needs every owner to
  review it and update their policy.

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
| No human or outside engine behind a bot | The bot has no sockets, no files, and stdin/stdout as its only channel | 2 |
| The bot that played is the one you registered | Salted commitment, a seat key bound to it by Google's attestation, a signed hash chain over every decision | 3, 11 |
| The operator can't query your bot without limit | One game per launch, strict sequence, decision cap, audit log of key releases | 4 |
| The loader is the published source | Reproducible build: independent builds give the same digest | 5 |
| Replies carry a move and nothing else | Strict reply schema with size bounds; the bot can't write to the loader's log | 12 |

**Not protected, or not yet:**

- **Google.** See above. Moving to Intel TDX, whose attestation is signed by the CPU and which
  has memory integrity, is planned but not built (audit finding 7).
- **Physical or hypervisor attacks combined with a hardware flaw** (the published attacks on SEV
  and its successors mostly need host privilege or physical access).
- **The referee's inputs.** The operator chooses every byte the bot is sent. Until observations
  are canonical and publicly rerun (below), the referee could slip a favored bot hidden
  information, and nobody could tell from the transcript alone (finding 6). Treat every request
  as hostile input, too: a parser or memory-safety bug in your bot lets the operator run code
  inside the VM, with your plaintext in reach.
- **Imitation.** Rated games are public, so anyone can learn from your bot's moves. That's true
  of every kind of entry, zk included.
- **Timing.** The loader logs how long each decision took, and the referee sees it. That reveals a
  little about how hard the bot searched.
- **Collusion through the board.** An opponent's moves are inputs, so a confederate in the other
  seat could signal with a prearranged pattern. Sybil accounts and thrown games are outside this
  design too.
- **Selective aborts.** The operator can kill a VM mid-game. Until the forfeit and recovery rules
  below exist, that is a lever (finding 9).

### The operator as referee

The operator also runs the referee: libaw's engine applies the rules and the luck, and sends each
bot its view. That part is trusted **only as far as a public rerun can check it**: once
observations are canonical, anyone will be able to replay the game from the published seed and
actions, recompute every observation each bot should have seen, hash it, and compare it with the
hashes in that bot's signed transcript. A referee that sent anything else is caught. **The rerun
is not built yet**, so in the pilot the referee is simply trusted.

## The bot contract

A verified bot is one executable that speaks **`bot stdio`**. The loader starts it once per game
as `bot stdio` and keeps it running until the game ends, so it may keep state between decisions.

- **Input:** one JSON object per line on stdin, one line per decision.
- **Output:** exactly one JSON object per line on stdout for each input line, in order. Nothing
  else on stdout. stderr goes nowhere.

### Observations

Each input line is the referee's request, compacted to one line: the request format of libaw's
HTTP bot contract ([CONTRACT.md](https://github.com/collinjackson/libaw/blob/main/docs/eval-harness/CONTRACT.md)),
which the referee sends to any HTTP seat:

```json
{"game": "GAME_ID", "player_id": 1, "seed": 12345, "bot": "LABEL",
 "powers": true, "dives": true, "banned": [],
 "state": {"gameState": {"terrain": {}, "buildings": {}, "units": {}, "players": {},
                         "currentTurnPId": 1}, "day": 5, "players": []}}
```

- `game`: the one game this launch serves. The loader refuses any other.
- `player_id`: the player to move, which is you.
- `seed`: a fresh number for each decision. Use it for any randomness, so that the same request
  gives the same answer. It tells you nothing about the game's luck.
- `powers`, `dives`, `banned`: the game's rule settings.
- `state`: your own view of the game (fog applies) in the shape of an AWBW replay turn, as
  CONTRACT.md and its `test-states/` describe.

The exact observation format is not final. Making it canonical is part of the public rerun work
(below). Ignore fields you don't know. An observation is at most 8 MiB.

### Actions

The loader checks each reply against a strict schema, re-encodes it with sorted keys, and records
exactly those bytes. A reply that fails the check is replaced with an `end_turn` (with an `error`
note), so your turn ends. The schema is CONTRACT.md's response, made strict:

```json
{"type": "end_turn"}
{"type": "power", "power": "COP"}
{"type": "build", "at": [7, 2], "unit": "Tank"}
{"type": "move", "unit_id": 202000001, "path": [[3, 4], [3, 5], [4, 5]], "then": {"type": "wait"}}
```

- `type`: `end_turn`, `power`, `build` or `move`.
- `power`: the power's name, at most 16 bytes. `unit`: an AWBW unit name, at most 32 bytes.
- Coordinates are `[x, y]` with each in 0..255. `path` is 1 to 64 points, starting at the unit's
  tile. A move must give `path`: the `"to"` shortcut in CONTRACT.md is not accepted here.
- `then.type` is one of `wait`, `attack`, `attack_seam`, `capture`, `load`, `join`, `supply`,
  `hide`, `unhide`, `delete`, `launch`, `repair`, `unload`, with `target` or `to` as `[x, y]`
  and `cargo_id` where that action needs them.
- `error` (optional): your own note, a string of at most 1024 bytes.
- `why` and `plan` (optional) are dropped. Any other field fails the check.
- A reply line is at most 64 KiB.

### Time

- **Think time:** each event announces a time per decision, and the referee waits that long for
  a reply (the pilot used 1 second per search; replies for the rest of a planned turn took a few
  milliseconds). What happens to a late reply is up to the event's rules, which aren't written
  yet.
- **Hard limits in the loader:** 150 seconds for one reply, after which the bot is killed and the
  seat's game ends; at most 4000 decisions a game (a 30-day game in the pilot took under 900);
  15 minutes idle between decisions; 4 hours for the whole launch.
- Wall-clock budgets make strength depend on the machine, and make games impossible to replay.
  Node budgets with a seeded, deterministic bot are planned (below). Write your bot so it can
  take a fixed amount of work in place of a time limit.

### The sandbox

The bot runs with:

- **No network.** Every socket call fails, in its own empty network namespace, under a system-call
  filter. It can't reach the metadata server, Google's APIs or the referee.
- **No files.** Its root is a read-only tree holding only a C runtime. There is no `/proc`, no
  `/tmp` and nothing writable. The bot's own binary is run from memory and never appears on disk.
- **A single process.** One executable, run as an unprivileged user in its own PID namespace.
  Threads are fine. There are no other programs to start, and no helper processes or files to
  share between them.
- **Only its bundle's environment.** The environment variables are exactly those in the env file
  you seal with it, and nothing from the VM.
- **No memory between games.** Each launch is a fresh VM and a fresh process.
- **Machine:** the operator picks one machine type for every seat in an event, the operator's
  own bots included. The pilot used 2 vCPUs and 8 GB. There's no GPU tier yet.

## Step by step

The examples use `gcloud`. Every `<...>` is a placeholder. Your own names and the operator's are
not secrets: they appear in launch settings, in logs and in published attestation tokens. Your
policy protects you, not their obscurity.

From the operator you need (to be published with the loader):

- `<OPERATOR_PROJECT>`: the project the bot VMs run in;
- `<OPERATOR_WORKLOAD_SA>`: the service account those VMs run as;
- the loader source at a tagged release, and its digest.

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

The `seal` tool (to be published) takes your bot, an optional env file (`KEY=VALUE` lines that
become its whole environment) and that key:

    seal -key projects/<OWNER_PROJECT>/locations/<LOCATION>/keyRings/<RING>/cryptoKeys/<KEY> \
         -bot ./bot -env bot.env -out <PREFIX>

It packs the bot, the env file and 32 fresh random bytes (the salt) into an archive, encrypts the
archive under a new AES-256-GCM data key, and has KMS wrap the data key. It writes:

- `<PREFIX>.enc`, the encrypted bundle, and `<PREFIX>.dek`, the wrapped data key: upload both;
- `<PREFIX>.salt`: **keep it private.** With it you can later open your commitment to a judge;
- and it prints two values to publish: the **commitment**, a SHA-256 hash over the salt, the
  bot's hash and the env file's hash, and the **SHA-256 of `<PREFIX>.enc`**.

The salt means nobody can confirm a guess at your bot by hashing candidates. A new commitment is a
new rating entry: sealing a new version starts a new one.

### 3. Set up your own project

Do all of this in **your** project, not the operator's. Grant the operator nothing.

**The bucket:**

    gcloud storage buckets create gs://<BUCKET> --location <LOCATION> \
        --uniform-bucket-level-access --public-access-prevention --project <OWNER_PROJECT>
    gcloud storage cp <PREFIX>.enc <PREFIX>.dek gs://<BUCKET>/

**One workload identity pool and provider per sealed bot.** The grants below go to every identity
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

There's no `bots.json` list for verified bots yet. During the pilot, open an issue on this repo
with:

- a name for the entry;
- the **commitment** and the **ciphertext SHA-256** that `seal` printed;
- the **loader digest** you pinned;
- `BUNDLE`, `KMS_KEY` and `WIP`, which the operator needs to launch your bot.

The commitment is fixed for the entry. Don't overwrite the bundle: a different bundle gives a
different commitment, and its games won't verify against your entry.

### 6. Check a game

Before a game the referee fetches the seat's **attestation**: a token from Google, with an audience
of the ladder's own (so it can't be exchanged for any owner's key), whose nonce is a hash of the
seat's fresh public key, the bundle's commitment, the game and the seat. It is Google's signed
statement that the pinned loader, running that bundle for that game and seat, holds that key.

During the game the loader signs every decision with that key, and each signature extends a hash
chain over the decision's index, the hash of the observation and the exact action bytes. At the
end it signs the chain's head, the number of decisions and why the game ended, so a transcript
can't be cut short. Then it hands the referee the transcript and exits.

The operator publishes each seat's transcript with the game. Check one with `verify` (to be
published):

    verify -digest <LOADER_DIGEST> -commitment <COMMITMENT> \
           [-obs observations.jsonl] [-jwks jwks.json] transcript.json

It checks:

- Google's signature on the seat token, against the attestation service's published keys (they
  rotate, so `-jwks` takes a saved copy for old games);
- the token's claims: Confidential Space, debug off, secure boot, a supported image, restart
  policy `Never`, your loader digest, and launch settings naming this game and seat;
- that the nonce is the hash of the transcript's public key, your commitment, the game and the
  seat;
- every entry's index, chain link and signature, and that each action is in the strict schema;
- the final signature over the head, the count and the end reason;
- with `-obs`, a file of the referee's request bodies one per line, that each observation hashes
  to what the bot signed.

Changing one byte of one action makes it fail.

## Not built yet

The pilot fixed the audit's critical and high findings except finding 6. These remain, and each
matters before a rated season:

- **Canonical observations and the public rerun** (finding 6). The transcript already commits to
  each observation's hash. What's missing is a canonical observation format and a public tool
  that replays the game, recomputes each view and compares hashes. Until then the referee is
  trusted outright for what it sends each bot.
- **Intel TDX** (finding 7): an attestation signed by the CPU, and memory integrity. The policy
  admits only plain SEV until TDX is tested.
- **Node budgets and determinism** (finding 8). Bots search against a wall clock today, so games
  can't be replayed into a fresh VM and strength depends on the machine. Every seat should run a
  fixed amount of work, seeded, in identical VMs.
- **The Spot policy and recovery** (finding 9). The pilot ran on Spot VMs, which can be reclaimed
  mid-game. Rated games will run on on-demand VMs, a game that dies will be recovered by replaying
  the signed transcript into a fresh VM, and no outcome will void a game. Written forfeit rules
  for crashes, key outages and startup failures are still to come.
- **The published, reproducible loader image and its source.** The image builds reproducibly
  (pinned base images and toolchain, fixed timestamps, independent builds giving the same digest),
  but its source, the build recipe, `seal` and `verify` are **to be published**, and this page will
  link them. Until they are, you can't check the digest yourself, and that check is what the
  `image_digest` clause rests on.
- **Also open:** the operator serving its own copy of your ciphertext (today the loader reads your
  bucket); the referee refusing a seat whose attestation doesn't match the entry, automatically,
  before the game; refused-launch tests for each remaining clause; a strict schema for requests,
  not just replies; the registry format for verified entries; and a GPU tier.

What the pilot did establish: key release gated on an attested image works, and a one-label
change to the image is refused; the genuine loader launched with another owner's bundle is refused;
a hostile bundle got nowhere through any channel the audit named; a reference bot played a full
game through the sandbox with a transcript that verifies; and compute overhead was a few percent,
with a game costing about a cent of VM time.

Later, a zk tier ([proofs.md](proofs.md)) can sit on top: turns sampled from a drand beacon after
the game and proven or re-executed, for disputes and for anyone who won't trust Google and AMD.
The commitment and the signed observations are meant to be the same in both.
