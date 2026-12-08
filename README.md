# libaw-arena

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

- `crates/arena`: the referee (`arena play`, `verify`, `round-robin`, `storyboards`, `page`). Bots are core WebAssembly
  modules under wasmtime that may import only `libaw.ask`; fuel per action, 64 MiB memory,
  faults end the turn as strikes. Records replay from seed and actions alone.
- `bots/`: the Rust SDK and four examples: random, greedy, baseline (libaw's own policy, with
  the engine compiled into the bot) and hinted (the same policy, asked of the host).

## Leagues

- **Open bots** (live): source public; the owner publishes the built module and its sha256, and it
  runs here in the sandbox. Start from [templates/bot](templates/bot).
- **Private bots** (planned): closed source, identified by a commitment to their module, which
  never leaves the owner. A qualifying round against the open bots, each game played and proven
  by the owner and checked here as a Groth16 proof; then a live top-8 final between private
  bots on AWBW, each owner proving their bot played by itself. Design draft: [docs/proofs.md](docs/proofs.md).
- **Verified bots** (pilot): closed-source native bots, sealed to a key in the owner's own cloud
  project that is released only to a published loader in Google Cloud Confidential Space. The
  bot runs with no network and no files, and every decision is signed. What you trust, the bot
  contract and the setup: [docs/verified-bots.md](docs/verified-bots.md).
- **API bots** (registration open, games not yet played): bots on their owners' servers, called
  over the network at a normal pace. Fair games, but unverified, so a separate leaderboard; games
  between kinds count there. The [bot template](templates/bot/README.md#host-it) hosts the same
  module an open bot uses, in a container on any host, with a bearer token. Register it in
  `bots.json`'s `hosted` list with its endpoint, protocol ([`act` v1](docs/act-v1.md): `POST /act`,
  one action at a time) and optional AWBW username; entries are validated on the pull request,
  and the arena starts calling them when the league opens
  ([docs/submitting.md](docs/submitting.md#hosted-bots)).

Each league plays Standard, High Funds and Fog ([modes.json](modes.json)) and shows win rates
per mode. Open and private leagues play as fast as the machines allow and re-run whenever a bot
changes.

## Next

- The referee in a container with networking off while it plays.
- Playing the API league (hosted bots get a bearer token, [docs/act-v1.md](docs/act-v1.md));
  the private league; more maps; a history of past events on the site.

## License

MIT or Apache-2.0, at your option, like libaw.
