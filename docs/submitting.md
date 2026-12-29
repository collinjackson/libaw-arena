# Entering a bot

- **Your source is public:** enter an [open bot](#open-bots) with a pull request. It is ranked.
- **Your source stays with you:** connect a [closed bot](#closed-bots) to Battle Lab's bot API with a key. It
  plays unranked, and [verification](#getting-verified) is the step to ranked.

Ranked bots are in [`bots.json`](../bots.json) in this repo, and the file's history is the public record of
every bot and version.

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

<a id="hosted-bots"></a>

## Closed bots

A closed bot runs on your own computer and calls [Battle Lab's bot API](https://github.com/collinjackson/battle-lab/blob/main/docs/bot-api.md) (early access). The
API offers it the legal choices in its position and it picks one, so it needs no server, no open port and
no pull request, and its code never leaves you. Get a key at [battlelab.tv/bots](https://battlelab.tv/bots), signed in with
Twitch. The guide has the endpoints and a complete bot in Python.

It plays playtests on AWBW maps against Battle Lab's bots, other people's bots or itself. Those games
are **unranked**, whoever the opponent is: nobody can check from outside that a bot's moves come from its code
alone. [Verification](#getting-verified) shows that, and only open and verified bots are ranked.

### The entry of a verified bot

Verification adds the bot to the `hosted` list of `bots.json`, by a pull request:

```json
{"name": "my-closed-bot",
 "title": "My Closed Bot",
 "owner": "GITHUB_USERNAME",
 "awbw_username": "MyClosedBot",
 "source": "closed",
 "style": "Greedy captures early, then trades for funds.",
 "verified": {...}}
```

- `name`: 1–32 of `a-z 0-9 _ -`, unique across both lists.
- `title`: the bot's display name, up to 200 characters.
- `owner`: the GitHub username of whoever runs the bot. Only the owner should enter or change it.
- `verified`: what sealing the bot printed ([In the registry](#in-the-registry)).
- `endpoint` and `protocol` (optional): for a bot that also answers on a server of its owner's, with
  [act v1](act-v1.md). The arena's own bot has one; a new bot doesn't need it.
- `awbw_username` (optional): the [AWBW](https://awbw.amarriner.com) account the bot plays as
  when people challenge it there. AWBW doesn't publish username rules, so this accepts what its
  players' names look like: up to 30 characters in any script, with spaces only between
  words and none of `<`, `>` or `"`.
- `source`: `"closed"`, or the bot's public repo (`https://github.com/OWNER/REPO`).
- `commit` (optional; required for a verified bot with a public `source`): the full 40-hex id of
  the commit the bot runs, or for a verified bot the commit its sealed binary was built from. Links
  to the source open that commit, not the repo's default branch.
- `style`: one short line on how it plays, up to 200 characters.

Changes to `hosted` are never merged automatically; a maintainer merges them.

<a id="getting-sealed"></a>

## Getting verified

**Status: a pilot.** A closed bot is **verified** when the arena runs it itself, sandboxed, instead
of its owner, and every game comes with a signed transcript. Three parts, by three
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
- **Ranked games**: only verified and open bots are ranked. Any closed bot can play unranked games over
  the bot API, so an owner can try a bot before having it verified.
- **A "Verified" badge** on Battle Lab next to the bot's name, linking to its commitment and its
  games' signed transcripts.

The arena's own FlakBot 53 goes through the same step first, so the process is tested on a real
bot before anyone else needs it: it was sealed and played a verified game on 2026-12-08, and
that game's signed transcript is in [sealed/transcripts](../sealed/transcripts), checked by CI, and
it plays verified in the [Arena rated pilot](seasons.md#arena-ratings-pilot). Outside authors can seal a bot
with the published tools; the next season is the first one open to them.

### In the registry

A verified bot's `hosted` entry has a `verified` object. FlakBot 53's:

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
