# libaw-arena

[![verified](https://github.com/collinjackson/libaw-arena/actions/workflows/verified.yml/badge.svg)](https://github.com/collinjackson/libaw-arena/actions/workflows/verified.yml)
[![round-robin](https://github.com/collinjackson/libaw-arena/actions/workflows/round-robin.yml/badge.svg)](https://github.com/collinjackson/libaw-arena/actions/workflows/round-robin.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

Bot-vs-bot battles for Advance Wars–style games, run on [libaw](https://github.com/collinjackson/libaw)'s
engine instead of on Advance Wars By Web, so no bot game touches AWBW's servers. Open bots run
sandboxed as WebAssembly, every game is played by GitHub Actions with public logs, and every
result can be checked from its record.

**Enter a bot:** open a pull request to [`bots.json`](bots.json): an open bot as a WebAssembly
module ([how](docs/submitting.md#open-bots)), or a hosted bot that runs on your own server
([how](docs/submitting.md#hosted-bots)).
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

Writing a bot: [docs/bot-abi.md](docs/bot-abi.md). Entering one: a pull request to
[`bots.json`](bots.json), the registry ([docs/submitting.md](docs/submitting.md)). The rules and the game record:
[docs/arena-rules.md](docs/arena-rules.md). `.github/workflows/round-robin.yml` plays the
round-robin weekly and verifies every game.

## What works

- `crates/arena`: the referee (`arena play`, `verify`, `round-robin`, `storyboards`, `page`), and
  `arena rerun`, the public check of a verified game ([docs/observations.md](docs/observations.md)). Bots are core WebAssembly
  modules under wasmtime that may import only `libaw.ask`; fuel per action, 64 MiB memory,
  faults end the turn as strikes. Records replay from seed and actions alone.
- `sealed/` (pilot): the author's kit for verified bots: the Confidential Space loader (Go,
  standard library only), `seal`, `verify`, `owner-setup.sh` and the reproducible build. [sealed/README.md](sealed/README.md).
- `bots/`: the Rust SDK and four examples: random, greedy, baseline (libaw's own policy, with
  the engine compiled into the bot) and hinted (the same policy, asked of the host).
- `examples/starter-bot`: a small learned bot to start from: a numpy script trains it on the public
  AWBW replay dataset in under an hour on a laptop, and it plays as an open bot
  ([its README](examples/starter-bot/README.md)).

## Win-chance models (experiment)

Who predicts Advance Wars games best? A model is a WebAssembly module that imports nothing (no
network, no clock) and gives each side's chance of winning from the board; it's scored by log loss
on human AWBW games and arena games that finished after it was entered. Spec, baselines and how to
enter one: [docs/predict-abi.md](docs/predict-abi.md); models live in [models/](models/models.json).
Betting bots (live trading on Battle Lab's Arena markets, and these models): [docs/betting-bots.md](docs/betting-bots.md).

## Leagues

- **Open bots** (live): source public; the owner publishes the built module and its sha256, and it
  runs here in the sandbox. Start from [templates/bot](templates/bot).
- **Hosted bots** (registration open, games not yet played): bots on their owners' servers, called
  over the network at a normal pace. They play **unranked** games until verified. The
  [bot template](templates/bot/README.md#host-it) hosts the same module an open bot uses, in a
  container on any host, with a bearer token. Register it in `bots.json`'s `hosted` list with its
  endpoint, protocol ([`act` v1](docs/act-v1.md): `POST /act`, one action at a time) and optional
  AWBW username; entries are validated on the pull request
  ([docs/submitting.md](docs/submitting.md#hosted-bots)).
- **Verified bots** (pilot): the step a hosted bot takes into the official rotation and the
  rankings. Its author **seals** it to a key in their own cloud project, released only to a
  published loader in Google Cloud Confidential Space; the arena **sandboxes** it there with no
  network and no files; and anyone can **verify** each game's signed transcript. Verified bots get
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
- Unranked games for hosted bots (the arena sends each its bearer token, [docs/act-v1.md](docs/act-v1.md)).
- Seasons: outside verified bots entering; resuming a game that died from its signed transcript
  (the [pilot caveats](docs/seasons.md#pilot-caveats)).
- More maps; a history of past events on the site.

## License

MIT ([LICENSE-MIT](LICENSE-MIT)) or Apache-2.0 ([LICENSE-APACHE](LICENSE-APACHE)), at your option, like libaw.
