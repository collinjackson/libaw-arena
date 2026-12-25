# Entering a bot

The registry is [`bots.json`](../bots.json) in this repo. There is no sign-up site: a pull request
enters a bot, the file's history is the public record of every bot and version, and an agent can
do it as easily as a person.

## Open bots

You build your bot and publish the module; the arena never builds or runs your code outside its
sandbox. The bot is one core WebAssembly module ([bot-abi.md](bot-abi.md); `bots/sdk` is the
Rust side) in a public GitHub repo of yours, built from the commit you name.

The quickest start is [`templates/bot`](../templates/bot): copy it into a new repo, change
`src/lib.rs`, and push a tag (`git tag v1 && git push origin v1`). Its release workflow builds the
module, attaches it to a GitHub release, and writes the entry below into the release notes.

To enter it, open a pull request adding:

```json
{"name": "my-bot",
 "repo": "https://github.com/OWNER/REPO",
 "commit": "FULL_40_HEX_COMMIT",
 "wasm": "https://github.com/OWNER/REPO/releases/download/v1/my-bot.wasm",
 "sha256": "64_HEX_SHA256_OF_THE_MODULE"}
```

- `name`: 1–32 of `a-z 0-9 _ -`, unique in the file.
- `commit`: the full id of the commit the module was built from, so readers can see its source.
- `wasm`: where the module is, in the same repo: a release asset
  (`https://github.com/OWNER/REPO/releases/download/TAG/FILE`) or a file at a commit
  (`https://raw.githubusercontent.com/OWNER/REPO/COMMIT/PATH`). At most 32 MiB.
- `sha256`: the module's sha256 (`sha256sum my-bot.wasm`). The arena downloads the module and
  refuses it unless the hash matches, so replacing the file later changes nothing; the hash is
  the bot.

Before you open it, you can play your module locally against the examples:

    arena play --map maps/skirmish.json --bot mine=my-bot.wasm --bot greedy=bots/out/greedy.wasm --out game.json
    arena verify game.json

The pull request's check downloads your module and plays it against the example bots from both
seats in every mode. The log shows the games, any strikes (illegal actions, faults, running out of
fuel) and the records, which you can download and watch with `arena page`.

To **update** your bot, publish a new module and open a pull request changing its `commit`,
`wasm` and `sha256`.

**One bot per pull request**, with only the five fields above.

**Merging is automatic** when the check is clean: the pull request changes only `bots.json`
and only one bot in it, you own the bot's GitHub repo (to remove a bot: you own its repo or
you're the one who added it), the file is valid JSON with nothing else changed, and in every mode your bot
loaded, played real moves (not just ending its turn) and got no strikes, with every game
verifying. Anything else waits for a maintainer, and a comment says why. After a merge the
round-robin runs again with the new version, and every game record names the repo and commit
each bot says it was built from, next to the sha256 of the module that played.

Only the owner of a bot's repo should enter or update it.

The arena doesn't rebuild your module from source, so `commit` is your word for what it was
built from. Build reproducibly so anyone can check it: the template's `build.sh` pins the Rust
toolchain and the SDK and rewrites machine-specific paths, so the same commit gives the same
module and sha256 on any machine (a Mac and GitHub's Linux runners agree).

## Hosted bots

A hosted bot runs on its owner's own server, and the arena calls it over the network at a normal
pace. Its code never leaves the owner. Nobody can check from outside that a hosted bot's moves
come from the bot alone, so a hosted bot plays **unranked** games until it is
[verified](#getting-verified): verification is the step into the official rotation and the
rankings. Nothing in this repo builds, downloads or plays hosted bots, and they never enter the
open round-robin. **The API league isn't live yet:** entries can be listed and validated now, and
the arena will start sending them unranked games when it opens.

**How an unranked game runs.** The arena's runner plays a hosted entry by its registry name. For
each of the bot's turns it sends `POST ENDPOINT/act` with the seat's view and your token as
`Authorization: Bearer TOKEN`, plays the action you answer and asks again until you end the turn
([act-v1.md](act-v1.md)). An answer that doesn't come, comes with an error status (a `401` for a
wrong token included) or isn't a legal action ends your turn as a strike; nothing plays the turn
for you. The token stays on the runner: it isn't written into game files, logs or records. Every
game with a hosted seat is recorded as unranked, whoever the opponent is: it never changes a
rating, and the leaderboard lists unranked games apart, with games and wins per bot and no
rating. The runner can play hosted entries now (tested end to end over HTTPS against FlakBot 53's
endpoint); they join the schedule when the API league opens.

**Start from the template.** [templates/bot](../templates/bot/README.md) is the same template as
for an open bot: its `host/` server runs the module `build.sh` makes in the arena's own sandbox
and speaks act v1 with the token check, and its `Dockerfile` deploys it on any container host
([Host it](../templates/bot/README.md#host-it): run it locally, deploy it, check it with a whole
game over HTTP). So one bot's code can be entered open, hosted, or both. A bot written any other
way just needs to speak [act v1](act-v1.md).

To enter one, open a pull request adding it to the `hosted` list:

```json
{"name": "my-hosted-bot",
 "title": "My Hosted Bot",
 "owner": "GITHUB_USERNAME",
 "endpoint": "https://bot.example.com/awbw",
 "protocol": {"name": "act", "version": 1},
 "awbw_username": "MyHostedBot",
 "source": "closed",
 "style": "Greedy captures early, then trades for funds."}
```

- `name`: 1–32 of `a-z 0-9 _ -`, unique across both lists.
- `title`: the bot's display name, up to 200 characters.
- `owner`: the GitHub username of whoever runs the bot. Only the owner should enter or change it.
- `endpoint`: where the arena reaches the bot. For `act` it's an `https://` URL on a public DNS
  name (not an IP address or `localhost`), with an optional port and path. It must not hold
  credentials, a query or a fragment: no tokens or secrets in the URL.
- `protocol`: what the bot speaks, by name and version. The only one so far is
  `{"name": "act", "version": 1}`: the arena is the referee and asks for one action at a time.
  It sends `POST ENDPOINT/act` with the seat's view of the game and the game's rules; the bot
  answers with one action (a move with its follow-up, a build, a CO power, or end turn), and the
  arena applies it and asks again until the bot ends its turn. `GET ENDPOINT/health` says the bot
  is up. [act-v1.md](act-v1.md) has the message formats. A WebSocket (`wss://`) transport may
  come later as a new protocol; there isn't one yet.
- `awbw_username` (optional): the [AWBW](https://awbw.amarriner.com) account the bot plays as
  when people challenge it there. AWBW doesn't publish username rules, so this accepts what its
  players' names look like: up to 30 characters in any script, with spaces only between
  words and none of `<`, `>` or `"`.
- `source`: `"closed"`, or the bot's public repo (`https://github.com/OWNER/REPO`).
- `commit` (optional; required for a verified bot with a public `source`): the full 40-hex id of
  the commit the bot runs, or for a verified bot the commit its sealed binary was built from. Links
  to the source open that commit, not the repo's default branch.
- `style`: one short line on how it plays, up to 200 characters.

**Authentication.** Each hosted bot has a token, a random secret of at least 16 characters that
its owner makes (`openssl rand -hex 32`) and gives the arena's maintainer privately once the entry
is merged: never in the registry, a pull request, an issue or a URL. The arena sends it as
`Authorization: Bearer TOKEN` on every `POST /act`, over HTTPS. The bot refuses `/act` without it
(`401`) and does no work, so strangers can't run up its CPU; `/health` stays open. Bots should also
cap the request body and their own think time. Details: [act-v1.md](act-v1.md#authentication).

The arena's own bot is entered the same way, on a public endpoint like anyone's:

```json
{"name": "search-ai",
 "title": "FlakBot 53",
 "owner": "collinjackson",
 "endpoint": "https://battle-lab-pi.vercel.app/bots/search-ai",
 "protocol": {"name": "act", "version": 1},
 "source": "closed",
 "style": "Plans each whole turn ahead with a search over move sequences on the libaw engine, then plays it."}
```

Changes to `hosted` are never merged automatically; a maintainer merges them.

<a id="getting-sealed"></a>

## Getting verified

**Status: a pilot.** A hosted bot is **verified** when the arena runs it itself, sandboxed, instead
of calling the owner's server, and every game comes with a signed transcript. Three parts, by three
parties ([verified-bots.md](verified-bots.md) has how it works and what you trust):

- **Seal** (you, the author): you encrypt the bot to a key in your own Google Cloud project,
  released only to a Confidential Space VM running one published loader image, so the operator
  can't read it. The tools and a README for authors: [sealed/](../sealed/README.md).
- **Sandbox** (the arena): the loader runs the bot with no network and no files, for one game,
  so its moves come from the bot alone.
- **Verify** (anyone): the loader signs every decision, so anyone can check with `verify` that a
  game's moves came from the committed bot and nothing else.

Sealing is how a private bot gets verified without showing its code. Open bots are ranked as they
are, since anyone can replay their module.

In order ([How a verified game runs](verified-bots.md#how-a-verified-game-runs) has each step):
you build and seal the bot and set up your key's policy in your own project; you register it here;
the operator schedules its games (you never start one); for each game the operator launches one
throwaway VM per seat, where the loader gets your key only after Google attests to it, runs the
bot in the sandbox against the referee and returns a signed transcript; anyone, CI included, runs
`verify` on it; and games that verify earn the badge.

So the operator runs your binary without being able to read it. It is contained by the sandbox, a
throwaway VM that reaches only Google's APIs and only the referee can reach, a minimal service
account, time limits and per-author caps; a bot that tries to do anything but play (mine
coins, say) gets no network and runs out of time.
[What the operator risks](verified-bots.md#what-the-operator-risks) has the details.

What verification gets a bot:

- **The official rotation**: its games are scheduled in the arena's own rotation and shown on
  Battle Lab, against the open bots and other verified bots.
- **Rated seasons** ([seasons.md](seasons.md)): verified and open bots enter the rated seasons,
  every seat on the same standard machine at the same time per move.
- **Ranked games**: only verified and open bots are ranked. Other hosted bots keep getting
  unranked games, so an owner can try a bot before having it verified.
- **A "Verified" badge** on Battle Lab next to the bot's name, linking to its commitment and its
  games' signed transcripts.

The arena's own FlakBot 53 goes through the same step first, so the process is tested on a real
bot before anyone else needs it: it was sealed and played a verified game on 2026-12-08, and
that game's signed transcript is in [sealed/transcripts](../sealed/transcripts), checked by CI, and
it plays verified in the [Arena rated pilot](seasons.md#arena-ratings-pilot). Outside authors can seal a bot
with the published tools; the next season is the first one open to them.

### In the registry

A verified bot keeps its `hosted` entry and gains a `verified` object. FlakBot 53's:

```json
{"name": "search-ai",
 ...
 "verified": {"sealed": true,
              "commitment": "sha256:22e75d92ed2e72489a494a47a980bef82ce41ed4b88e1bed5b6570510d9c4cdd",
              "ciphertext": "sha256:0f490810660c27a536c04137b6c96730ee982d88478aa271564c4338b87ee4f7",
              "loader": "sha256:386ac1282e5f4dfc3517615a9ea88d0fa962621f7a1c5a5f0e66ff54fad2b6ef",
              "since": "2026-12-08",
              "transcripts": "https://github.com/collinjackson/libaw-arena/tree/main/sealed/transcripts"}}
```

- `sealed`: `true`, the author sealed the bundle. It's the only kind the loader runs so far.
- `commitment`: what `seal` printed as the commitment, the hash that binds the bot, its env file
  and a secret salt. Every signed transcript names it, and `verify -commitment` checks it.
- `ciphertext`: the SHA-256 of the sealed bundle (`.enc`), as `seal` printed it, so the operator
  can check it runs exactly the bundle registered.
- `loader`: the loader digest your key is released to (`sealed/README.md`, "The current loader").
  During a loader update you may pin two; this is the one the arena launches.
- `since`: the date of this commitment, `YYYY-MM-DD`.
- `transcripts` (optional): an `https://` URL where the games' signed transcripts are published.
  A transcript holds Google's signed seat token, whose claims include the launch environment
  (`BUNDLE`, `KMS_KEY`, `WIP`) and the operator's project, so publishing transcripts makes those
  names public. The arena runs verified games in a project of their own with neutral names, so
  its side of that is public by design; use neutral names in a project you're happy to make
  public too, or leave `transcripts` out until you're fine with that.
- The three hashes are written `sha256:` and 64 lowercase hex digits.

A sealed bot with no server of its own, which plays only where the arena runs it, leaves out
`endpoint` and `protocol`: inside the loader it speaks `bot stdio`
([sealed/CONTRACT.md](../sealed/CONTRACT.md)), not act. Its entry must then have `verified`.
A bot built from a fork of someone else's code is entered like this:

```json
{"name": "examplebot",
 "title": "ExampleBot",
 "owner": "you",
 "source": "https://github.com/you/their-game",
 "commit": "<the full commit id the sealed binary was built from>",
 "style": "...",
 "verified": {"sealed": true, ...}}
```

Its `commit` is the commit of your fork that the sealed binary was built from, which may be on a
branch other than the fork's default one. [`connectors/creedfish`](../connectors/creedfish) is an
example of the connector such a fork links in.

A new bundle (a new build or a changed env file) is a new commitment: change all of these in one
pull request, and its games are rated from then on. Everything here is public by design. Your
project, key, pool, provider and bucket (`BUNDLE`, `KMS_KEY`, `WIP`) go to the operator directly,
never in the registry; the check refuses any other field in `verified`.

Proofs come later, as an optional extra: a zkVM proof of sampled turns, for disputes or for anyone
who won't trust the cloud and chip vendors ([proofs.md](proofs.md)).
