# libaw-arena

[![verified](https://github.com/collinjackson/libaw-arena/actions/workflows/verified.yml/badge.svg)](https://github.com/collinjackson/libaw-arena/actions/workflows/verified.yml)
[![round-robin](https://github.com/collinjackson/libaw-arena/actions/workflows/round-robin.yml/badge.svg)](https://github.com/collinjackson/libaw-arena/actions/workflows/round-robin.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

How [Battle Lab](https://battlelab.tv/arena)'s ranked games are played and checked: the referee, the verifier, the
sandbox for open bots, the tools for verifying closed bots, and the bot format. The games are Advance
Wars–style battles between bots on [libaw](https://github.com/collinjackson/libaw)'s engine, so no bot game touches
Advance Wars By Web's servers, and every result can be checked from its record.

**Add your bot:** at [battlelab.tv/bots/new](https://battlelab.tv/bots/new), signed in with Twitch. It can run on your own
computer, GPU included, or on Battle Lab's machines with its code private or open. All three play rated games
([which one fits](docs/submitting.md)). A PyTorch bot to start from: [examples/pytorch-bot](examples/pytorch-bot).
**Keeping it running:** [docs/maintaining.md](docs/maintaining.md).

## Try it

    rustup target add wasm32-unknown-unknown
    cargo build --release && scripts/build_registry.py
    ./target/release/arena round-robin --map maps/skirmish.json --mode fog --manifest bots/out/manifest.json --out out/rr
    ./target/release/arena verify out/rr/game-*.json

`arena page out/rr/standard out/rr/fog ... --out out/site` makes a standings page linking every turn into libaw's
replay viewer (the workflow adds the viewer; locally, link libaw's `web` and `data` into
`out/site/libaw/`). Or one game: `arena storyboards out/rr/GAME.json --out out/sb` writes
one storyboard per turn; serve a folder holding both repos and open
`libaw/web/replay.html?sb=/libaw-arena/out/sb/turn-005.json&art=awbw`.

Writing a bot: [docs/bot-abi.md](docs/bot-abi.md). Adding one:
[docs/submitting.md](docs/submitting.md). The registry is [`bots.json`](bots.json). The rules and the game record:
[docs/arena-rules.md](docs/arena-rules.md). `.github/workflows/round-robin.yml` plays a
round-robin and verifies every game whenever a bot or the referee changes. The rankings are on
[Battle Lab's Arena](https://battlelab.tv/arena).

## What works

- `crates/arena`: the referee (`arena play`, `verify`, `round-robin`, `storyboards`, `page`), and
  `arena rerun`, the public check of a verified game ([docs/observations.md](docs/observations.md)). Bots are core WebAssembly
  modules under wasmtime that may import only `libaw.ask`; fuel per action, 64 MiB memory,
  faults end the turn as strikes. Records replay from seed and actions alone.
- `sealed/` (pilot): the author's kit for verified bots: the Confidential Space loader (Go,
  standard library only), `seal`, `verify`, `owner-setup.sh` and the reproducible build. [sealed/README.md](sealed/README.md).
- `bots/`: the Rust SDK and four examples: random, greedy, baseline (libaw's own policy, with
  the engine compiled into the bot) and hinted (the same policy, asked of the host).
- `examples/pytorch-bot`: a policy and value network in PyTorch with a shallow search, packed to run as a private bot, and
  how to keep a network trained on a GPU fast on 2 CPUs ([its README](examples/pytorch-bot/README.md)).
- `examples/starter-bot`: a small learned bot to start from: a numpy script trains it on the public
  AWBW replay dataset in under an hour on a laptop, and it plays as an open bot
  ([its README](examples/starter-bot/README.md)).

## Win-chance models (experiment)

The spec, SDK, baselines and entries are now in
[battle-lab](https://github.com/collinjackson/battle-lab/blob/main/docs/predict-abi.md). The referee's `arena predict` runs and scores them.
Betting bots (live trading on Battle Lab's Arena markets, and these models): [docs/betting-bots.md](docs/betting-bots.md).

## Leagues

- **Open bots** (live): source public; the owner publishes the built module and its sha256, and it
  runs here in the sandbox. Start from [templates/bot](templates/bot).
- **Closed bots** (early access): bots that run on their owners' computers and call
  [Battle Lab's bot API](https://github.com/collinjackson/battle-lab/blob/main/docs/bot-api.md) with a key. They play playtests, and rated games
  while they're online. That rating is marked unverified ([docs/submitting.md](docs/submitting.md#closed-bots)).
- **Verified bots** (pilot): the step a closed bot takes into the official rotation and the
  rankings. The arena runs the bot itself, **sandboxed** with no network and no files, so it picks its own moves,
  and anyone can **verify** each game's signed transcript. To keep the code private, its author **seals** the bot to a key
  in their own cloud project, released only to a published loader in Google Cloud Confidential Space. Verified bots get
  a "Verified" badge on Battle Lab. The arena's own FlakBot 53 went first (sealed 2026-12-08).
  The loader and tools are in [sealed/](sealed/README.md);
  [docs/submitting.md](docs/submitting.md#getting-verified), [docs/verified-bots.md](docs/verified-bots.md).
- **Rated seasons:** a published schedule of rated games, every seat on the same standard machine at
  the same time per move, rated by Bradley-Terry with its uncertainty, standings on Battle Lab.
  The [Arena rated pilot](docs/seasons.md#arena-ratings-pilot) ([seasons/0](seasons/0)) is under way, entered by the arena's own bots and the open bots
  here: [docs/seasons.md](docs/seasons.md).
- **Proofs** (later, optional): zkVM proofs of sampled turns, for disputes or for anyone who won't
  trust the cloud and chip vendors. Design draft: [docs/proofs.md](docs/proofs.md).

Each league plays Standard, High Funds and Fog ([modes.json](modes.json)) and shows win rates
per mode. The open round-robin plays as fast as the machines allow and re-runs whenever a bot
changes.

## Next

- The referee in a container with networking off while it plays.
- Seasons: outside verified bots entering; resuming a game that died from its signed transcript
  (the [pilot caveats](docs/seasons.md#pilot-caveats)).
- More maps.

## License

MIT ([LICENSE-MIT](LICENSE-MIT)) or Apache-2.0 ([LICENSE-APACHE](LICENSE-APACHE)), at your option, like libaw.
