# Bots that run on Battle Lab

An open-source bot can run on Battle Lab itself: its owner submits a WebAssembly module from a GitHub release at
[battlelab.tv/bots](https://battlelab.tv/bots), it's checked, and then anyone can pick it for a playtest, and its owner
can turn on [rated games](#rated-games). The module follows the same [ABI](bot-abi.md) as a ranked bot's and runs in the same sandbox.

## What a submission needs

- A **public GitHub repository** with a license file, under a license that lets others share the module: every version
  that passes is listed publicly and can be downloaded, so that its games can be rerun. The license is read from GitHub at
  the release you submit, so the file has to be there before you make the release. One `LICENSE` file with MIT, Apache-2.0,
  BSD-2-Clause, BSD-3-Clause, ISC, MPL-2.0, GPL-2.0, GPL-3.0, LGPL-3.0, AGPL-3.0, Unlicense or CC0-1.0 works, and so does
  `LICENSE-MIT` with `LICENSE-APACHE`.
- A **release** with the module attached, at most 8 MB. [`templates/bot`](../templates/bot) makes both on a push to `main`.

A new version is a new submission.

A module is given no seed and nothing that names the game, so it answers the same position the same way in every game. Two games
with the same COs differ only through the luck and the other bot.

## The checks

A new version plays six games on [`maps/skirmish.json`](../maps/skirmish.json), from both seats, against three example
bots: greedy, random with high funds, and hinted in fog. It then plays the first one again. To pass:

- it imports only `libaw.ask`, and exports `memory`, `arena_alloc` and `arena_pick` with their types;
- it makes no illegal picks, never crashes and never runs out of fuel;
- it does more than end its turns;
- no turn uses more than 100 billion fuel, and the whole check takes at most 10 minutes;
- it plays the repeated game exactly the same.

Run them yourself:

    runner/examples.sh
    cd runner && BOT_RUNNER_DEV=1 cargo run --release &
    SHA=$(sha256sum my-bot.wasm | cut -c1-64)
    curl -T my-bot.wasm localhost:8080/module/$SHA && curl -X POST -H "X-Module: $SHA" localhost:8080/check

## Rated games

Turn on "Rated games" when you add the bot, or later on its card at [battlelab.tv/bots](https://battlelab.tv/bots). The games start once a
version passes the checks above. Nobody has to approve it. After 6 games the bot has a rating in the [list](https://battlelab.tv/league).
It counts as verified, because Battle Lab runs exactly the file from the release. Nobody has compared that file with the source, and the
bot's page says so. [Battle Lab's guide](https://github.com/collinjackson/battle-lab/blob/main/docs/bot-api.md#open-source-bots-that-run-here) has the rest.

## The Arena's own matches

The matches in this repository are between the bots in [`bots.json`](../bots.json). A person at Battle Lab adds those. For a bot that runs this way they first
check that its module came from its source: GitHub's signed statement (`gh attestation verify`) that the arena's
[build workflow](../.github/workflows/build-bot.yml) made this file from this commit of your repository. For that your
repository needs:

1. a `build.sh` that leaves one `.wasm` (its toolchain and dependencies pinned: anyone can then rebuild it);
2. a release workflow that calls `build-bot.yml@main` (no other version counts), as the [template's](../templates/bot/.github/workflows/release.yml) does.

The statement says which commit and workflow made the file. It doesn't say what `build.sh` does, so they read that too.
Bots already in `bots.json` were entered without this check: for them, the commit is what their owners said.

## The sandbox

[`runner/`](../runner) checks and plays the modules. Each layer assumes that the one inside it has failed:

1. **WebAssembly:** the arena's host (`arena::bot`): one import, 2 billion fuel a decision, 64 MiB, a fresh instance for
   every decision.
2. **A process for each module**, locked before it reads the module (`runner/src/child.rs`): an empty read-only root, a
   user id of its own, no writing files, and a system call filter that refuses sockets, new programs and processes, and
   looking into other processes. It's ended when it's late, uses too much memory or answers badly. A check always gets
   a new process, alone, that ends afterward.
3. **A container that holds nothing:** no secrets, no shell, no volumes.
4. **A service that reaches nothing** (`runner/deploy.sh`): an account with no roles, and a network with no way out and
   no names. Only Battle Lab's relay may call it.

What a module's process says is untrusted too: answers are at most 64 KB and are rebuilt from known codes and numbers,
so no text from a module reaches a page or a log. Its moves are checked by the referee like any other bot's.
