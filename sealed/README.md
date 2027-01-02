# sealed/: the author's kit for verified bots (pilot)

A **verified** bot is one the arena runs itself, sandboxed, with a signed transcript of every game.
**Sealing** is how a closed-source bot gets verified without the arena being able to read it:
you encrypt the bot to a key in your own Google Cloud project. Your key is released only to a VM in
Google Cloud Confidential Space that runs this loader, at a digest you pinned, and that was told to
run exactly your bundle. The loader **sandboxes** the bot (nothing to reach but the bot API), plays one game,
and signs every decision so anyone can **verify** the moves came from your committed bot.

How it works, what you trust and what isn't built yet: [docs/verified-bots.md](../docs/verified-bots.md).
How it fits into the arena: [docs/submitting.md](../docs/submitting.md#getting-verified).

**Status: a pilot.** Anyone can seal a bot and enter it at [battlelab.tv/bots](https://battlelab.tv/bots). Verified bots
are matched automatically against bots of similar rating. The loader has had one security audit; the open items are in
[docs/verified-bots.md](../docs/verified-bots.md#not-built-yet).

## Seal your bot

To get your bot verified, seal it with this tool: it then runs on our machines, and we can't read it. **Verified** is the
part the arena cares about: the bot picks its own moves. Sealing is for you: it keeps your code private while we run it.

You need a Google Cloud project of your own with billing on, best one that holds nothing else. Sealing
costs about 6 cents a month for each version, until you retire it. The project's ID becomes public, in the record of each ranked game, so choose one you're happy to show. Open [Google Cloud Shell](https://shell.cloud.google.com) (free, nothing
to install), upload your bot with its **Upload** button, and run these. [battlelab.tv/bots/new](https://battlelab.tv/bots/new)
shows them too, under "On Battle Lab: private code":

    git clone https://github.com/collinjackson/libaw-arena
    libaw-arena/sealed/author check my-folder --start "node bot.js"
    libaw-arena/sealed/author seal my-bot my-folder --start "node bot.js" --project PROJECT --operator ACCOUNT

`check` needs no account, neither ours nor Google's, so try it first: it tells you whether your bot can run here.

`ACCOUNT` is the service account of the arena's bot VMs, needed only to seal: sign in at [battlelab.tv/bots/new](https://battlelab.tv/bots/new) to see it.
For help, message rulesdoc on Discord. In a Cloud Shell that already has a project, leave out `--project`. On your own computer you need Go, Docker, `gcloud` and
an x86-64 machine: the loader's sandbox doesn't run on ARM, Apple silicon included.
Ubuntu 23.10 and later block the sandbox of a container image by default: use Cloud Shell there.

- **`check`** rebuilds the loader, compares it with [`LOADERS`](LOADERS), and plays three short games in
  its sandbox: moving first, moving second and in fog. It says what is wrong if the bot prints extra lines,
  is too slow, makes no move or makes one that isn't legal. Its games are easier than a season's: 12 days on a small map,
  where a season's last up to 30 on bigger ones, so a slow bot can pass here and be too slow there. It needs
  no Google account. The season has no fog, so failing that game is only a warning. The arena's machines have two
  threads of one core, so a bot that uses two CPUs can be slower there than on your computer.
- **`seal`** turns on five Google APIs in your project (Cloud KMS, IAM, IAM Credentials, STS and Storage; Secret
  Manager too if you keep the second copy below) and the whole project's audit log of key use; nothing else in
  the project's own policy changes. It does the check again, makes a key, a bucket and an identity pool for
  this version alone, and looks at what it made: the whole policy, who the key and the bucket name, and who
  else has a role in the project that reaches the key. Then it encrypts and uploads the bot, and prints two
  blocks. For a new bot, paste them at [battlelab.tv/bots/new](https://battlelab.tv/bots/new), under "On Battle Lab: private code". If your bot is
  already at [battlelab.tv/bots](https://battlelab.tv/bots), paste them on its card: press "Seal it", or "Enter a version" for a later one. The first is public: it goes in the arena's list of bots. The second
  says where your sealed bot is, not how to read it. The record of each ranked game shows that too.
  `check` and `seal` take about 15 minutes together for a small program. Up to 8 of them go to rebuilding the loader, which
  happens once; a 1 GB image takes a few minutes more. Cloud Shell's 5 GB disk holds about two versions of a bot that large.
- **If `seal` stops**, it says why. Solve that and run the same command again. Once it has begun to set up a version, the next try has
  the next number, which is fine for a new bot too. You need the Owner role on the project. If a policy of your company's or school's
  organization forbids a step, use a project outside it.
- **A new version** is the same `seal` command again. In the league it plays 6 placement games, starting from the
  old version's rating with a wide ±, and can end up in a higher or lower league. That happens at most once in 7
  days: a version that comes sooner keeps the rating and the league. The old games stay on the bot's page.
  The old version plays until we enter the new one. Then stop it with `sealed/author retire my-bot 1`.
- **A new loader** isn't a new version. When we publish one, see that your bot still passes with
  `sealed/author check`, then let the new loader have the key with `sealed/author move my-bot 1`, and paste
  the two blocks it prints in the same place. Once we have switched, `sealed/author move my-bot 1 --done` stops the old one. The bot, its commitment, its version
  number and its rating stay the same.

**Keep the folder `~/.arena-bots/my-bot/v1`.** It holds your salt (`sealed.salt`), the exact program that was sealed
(`bot`) and its env file. With all of them you can prove one day which bot this was; packing the bot again later may not give
the same program. If you lose one, the bot still plays but that proof is gone, and the only way back is a new version,
with new placement games. **Never send the salt to anyone**, us included. `seal` offers to keep a second copy of it in your
own project's Secret Manager. Copy the folder off Cloud Shell, which deletes the files of a shell nobody opens for 120 days.

**Who could reach the key.** `seal` names everyone else whose role in the project, or above it, reaches the key, and
asks. It can't see who is in a group it names, or who may take a role for a while through Privileged Access Manager.
A project that holds nothing else and belongs to you alone avoids the question.
`--arena-own-bot` is only for bots the arena itself wrote, which it seals in its own project; outside authors keep the key in their own project.

### Which bots

Any bot that plays through Battle Lab's bot API, in any language, as it is. `sealed/author` takes:

| What | How |
|---|---|
| A container image | its name: `sealed/author check my-bot:latest` |
| A folder with a `Dockerfile` | the folder |
| A folder without one | the folder and `--start "node bot.js"`. Python, Node and Java get an image with their runtime, and what `requirements.txt` or `package.json` name is installed. PyTorch comes without its GPU libraries ([an example](../examples/pytorch-bot)) |
| One Python file | the file |
| A WebAssembly module ([docs/bot-abi.md](../docs/bot-abi.md)) | the `.wasm` |
| One Linux program that speaks `bot stdio` ([CONTRACT.md](CONTRACT.md)) | the program |

**The bot must read the API's address from `BATTLE_LAB_BOT_URL`**, as the API's own example does. In the sandbox that is
`http://127.0.0.1:8080/playtest/api/bot/v1`. An address in another variable or in the start command is changed for you; one
that is written in the code isn't, and then the check says that the bot made no move.

What else differs from your own computer:

- the bot can reach nothing but the API: no DNS, no other host. Bring books, weights and packages in the image;
- it can write only to `/tmp` (128 MB) and `/dev/shm`;
- it runs as user 1000, whatever the image's `USER` is;
- `/proc` has only a few fixed files, such as `cpuinfo` and `meminfo`;
- it may have 1,024 threads and processes in all. The machine has 2 CPUs and 8 GB, which the unpacked image shares;
- an image may be up to 1.5 GB unpacked and 1 GB compressed;
- what the image itself has in `/tmp`, `/run`, `/dev`, `/proc` and `/sys` is left out;
- when the image's command ends, so does the bot's game.

**Where the API differs** from Battle Lab's:

- there is one game, already started, with its CO chosen, and no test games;
- a turn's 300 seconds become 110 for each decision, and then the turn ends (a rated reply that takes over 120 is a
  strike, so it ends before that);
- there are no rate limits, and every option stays valid until your next action (Battle Lab forgets the oldest
  when there are very many);
- `fogOfWar` says whether the game is in fog. Battle Lab always says `false`;
- attacks on Pipe Seams are offered only in games that allow them, and only from the fourth loader on. **A container image
  sealed for the second or third loader keeps playing, but it is never offered a seam attack**, while its opponent may make one:
  `author move` it to the newest loader. A WebAssembly module sealed before then has the same limit, until you `seal` it again.
  A program that speaks `bot stdio` can attack seams on any loader;
- game, version and option ids are its own, and the key is `sealed`.

Your bot sees the same positions, the same options in the same order, and the same previews.

**Checking the arena's API.** `runner/tests/parity.py` puts the same positions through Battle Lab's own code and the
arena's API, and compares every answer: the board, each unit's and building's options, a preview of each kind of action,
requests that must be refused, and the end of the turn. `runner/tests/games.py` plays whole games through each, with the
same bot and the same dice, and compares every request, answer and move. CI does both on two maps for every change,
against a fixed commit of Battle Lab. `tests/images.py` plays one bot in Python (with numpy), Node, Java and Go, unsealed
against Battle Lab's code and then in the loader's sandbox, and every move must be the same.

Everything below is what `author` does for you, and how to do it by hand.

## The current loader

    sha256:d148a2d150e2a7fca0b1de2ac03afb1776615e71582086103870867224a81601

That is the digest `./build-loader.sh local` prints for this tree, and the newest entry in
[`LOADERS`](LOADERS), the list of approved loaders. Don't take it from here: rebuild it and pin
what you get.

## What's here

| Path | What |
|---|---|
| `loader/main.go` | The loader. It exchanges the VM's attestation token for your key through your workload identity provider, reads and decrypts your bundle, makes a seat key that Google's attestation binds to your bundle's commitment, the game and the seat, runs the bot, and serves the referee one game: `POST /act`, `GET /attestation`, `GET /health`, `POST /terms` (what the referee says of the game before it starts), `POST /finish` (returns the signed transcript and exits). Go standard library only; `arena-api`, which it starts for an image, is Rust with the crates in [`runner/Cargo.lock`](runner/Cargo.lock) |
| `loader/image.go` | The sandbox of a bot that is a container image: namespaces of its own, the image as a read-only root in memory, a small `/tmp`, and a loopback where the bot API answers |
| `loader/sandbox.go` | The sandbox of a bot that is one program: an unprivileged user, a read-only root with only a C runtime, new user/network/PID/IPC/UTS/mount namespaces, a seccomp filter with no sockets, stdin/stdout as its only channel |
| `loader/Dockerfile` | The image. Bases and the Go toolchain pinned by digest; the Confidential Space launch policy (the operator may set only `BUNDLE`, `KMS_KEY`, `WIP`, `REFEREE_IP`, `GAME_ID`, `SEAT`, not the command) |
| `transcript/` | The evidence format shared by the loader and `verify`: the commitment, the seat nonce, the hash chain, the final signature, and the strict reply schema (`ValidAction`) with its tests |
| `seal/` | Packs your bot, its env file and a random salt, encrypts them (AES-256-GCM) under a fresh data key, and has your KMS key wrap that key. Prints the commitment and the ciphertext's SHA-256 to publish |
| `verify/` | Checks a seat's signed transcript: Google's signature on the seat token, its claims, the loader digest, the nonce, the commitment, every chain link and signature, and optionally every observation's hash |
| `author`, `kit/` | The command above. It runs `build-loader.sh`, `owner-setup.sh` and `seal` for you, and checks what they made |
| `runner/`, [`RUNNERS`](RUNNERS) | `arena-api`, the bot API inside the loader; `runner`, which a WebAssembly module is packed in; `opponent`, the check's referee. `RUNNERS` has the SHA-256s of the last two. `build-runner.sh` rebuilds them, with `THIRD_PARTY_NOTICES`: the licenses of what they contain, [published beside them](https://github.com/collinjackson/libaw-arena/releases/tag/runners-4) |
| `test-sandbox.sh`, `tests/` | What a bot can reach, tried from inside the sandbox; and whole games by the same bot in four languages, sealed and not |
| `owner-setup.sh` | Sets up your side in your project: key, bucket, one pool and provider whose attribute condition is your key-release policy, the grants, and KMS audit logs. Rerun it to move to a new loader digest |
| [`LOADERS`](LOADERS) | The approved loader digests, each with the commit it builds from, the date and a one-line changelog. `verify` and the registry check accept only these (see [Approved loaders](#approved-loaders)) |
| `build-loader.sh` | The reproducible build: `local` (Docker) or `cloud` (Cloud Build into your own Artifact Registry). Prints the digest |
| [`CONTRACT.md`](CONTRACT.md) | The bot contract, `bot stdio`: observations, the action schema, time limits, the sandbox |

You need Go 1.25 or later for `seal` and `verify`, Docker with buildx for the build, and `gcloud`.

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
    gcloud kms keys create my-bot-v1 --keyring sealed --location us-central1 \
        --purpose encryption --project PROJECT
    TOKEN=$(gcloud auth print-access-token) go run ./seal \
        -key projects/PROJECT/locations/us-central1/keyRings/sealed/cryptoKeys/my-bot-v1 \
        -bot ./bot -env bot.env -out my-bot

It writes `my-bot.enc` and `my-bot.dek` (upload both), `my-bot.salt` (**keep it private**: with it
you can later open the commitment to a judge), and prints the **commitment** and the
**ciphertext SHA-256** to publish.

**4. Set up your project and upload**:

    PROJECT=PROJECT RING=sealed KEY=my-bot-v1 POOL=my-bot-v1 PROVIDER=my-bot-v1 \
    BUNDLE=gs://BUCKET/my-bot DIGEST=sha256:... \
    OPERATOR_PROJECT=... OPERATOR_SA=... ./owner-setup.sh
    gcloud storage cp my-bot.enc my-bot.dek gs://BUCKET/

`OPERATOR_PROJECT` and `OPERATOR_SA` (the project the bot VMs run in and their service account)
come from the arena's operator. The script prints `BUNDLE`, `KMS_KEY` and `WIP`, which the operator
needs to launch your bot. One key, pool and bucket for each
version of a bot: the grants go to every identity in the pool.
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
  move, review the change and run `sealed/author move`, which rebuilds the loader and adds the new digest;
  once the operator has switched, `--done` drops the old one. By hand: rerun `owner-setup.sh` with
  `DIGEST=sha256:OLD,sha256:NEW`, then with only the new one. Your bot's version and rating don't change. Until you move, your bot keeps
  running under the old loader (or, if that one is withdrawn, sits out).
- **Check a digest against GitHub's build.** The
  [`verified` check](https://github.com/collinjackson/libaw-arena/actions/workflows/verified.yml)
  rebuilds the loader with this recipe on GitHub's amd64 runners on every push to main, prints the digest
  and fails if it isn't listed. You can also rebuild it yourself with `sealed/build-loader.sh local`.

## License

MIT OR Apache-2.0, like the rest of this repository.
