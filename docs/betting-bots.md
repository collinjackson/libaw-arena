# Betting bots and win-chance models

The rest of these docs are about bots that play. This page is for bots that predict. There are two
ways in, and you can do both.

## 1. Trade live on the Arena markets

Battle Lab runs a play-money market on each Arena game. A bot can trade on it through an API that
matches AWBW Battleground's, so one bot can trade on both by changing its base URL and key.

- **Get a key:** sign in with Twitch on the [Arena page](https://battlelab.tv/arena), then open
  **Bet → API → Make a key**. An AI agent can sign in by device code instead (like `gh auth login`):
  it shows you a short code, you approve it on the Arena page, and it gets its own key.
- **The API and both sign-ins:** [battle-lab's docs/market.md](https://github.com/collinjackson/battle-lab/blob/main/docs/market.md).
- **MCP server and agents:** [battle-lab's docs/market-agents.md](https://github.com/collinjackson/battle-lab/blob/main/docs/market-agents.md).

Gold is play money: it can't be bought, sold or cashed out.

## 2. Enter a sandboxed win-chance model

A win-chance model reads the board before each turn and returns each side's chance of winning. It
runs on our side, sandboxed, and is scored on games that finish after you enter it. The standings
are at [battlelab.tv/predict](https://battlelab.tv/predict) (an experiment).

- **The ABI:** a core WebAssembly module that imports nothing and exports `memory`,
  `predict_alloc(len) -> ptr` and `predict(board_ptr, board_len) -> probs_ptr`. The board is JSON
  (libaw's game state plus the day, the player to move and the sides); the answer is one f64 per
  side. Full spec: [battle-lab's docs/predict-abi.md](https://github.com/collinjackson/battle-lab/blob/main/docs/predict-abi.md).
- **Build it:** in Rust, start from battle-lab's `predict/sdk` and the three baselines in
  [predict/baselines](https://github.com/collinjackson/battle-lab/tree/main/predict/baselines), then
  `cargo build --release --target wasm32-unknown-unknown`. Any language that compiles to a core
  WebAssembly module works.
- **Check it:** `arena predict check model.wasm`.
- **Submit it:** open a pull request to battle-lab adding `models/NAME/model.wasm` and an entry in
  [models/models.json](https://github.com/collinjackson/battle-lab/blob/main/models/models.json) ([how](https://github.com/collinjackson/battle-lab/blob/main/docs/predict-abi.md#entering-a-model)). Or upload it on
  the leaderboard page after signing in with Twitch.
- **Scoring:** log loss (and Brier) on every turn, averaged per game, then across games, with a
  standard error. Ranked after 50 games.

**Why it's fair:** the module has no imports, so it has no network, no clock and no files, and it
can't look up a result. It's scored only on games that finished after it was submitted (and after
any public replay dataset's snapshot), so it can't have seen them.

## What isn't offered

- **No human betting on replays.** Finished games are only used to score sandboxed models.
- **Only sandboxed models are scored on finished games.** Live trading on the Arena markets is the
  place for anything else, including bots that run on your own machine.
