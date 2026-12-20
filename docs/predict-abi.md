# Win-chance models (experiment)

Who predicts Advance Wars games best? A win-chance model reads the board before each turn and gives
each side's chance of winning. Models are scored only on games that finished **after** they were
entered, so nobody can have seen the results:

- human games on [Advance Wars By Web](https://awbw.amarriner.com) (AWBW) that ended after the
  model was entered, and
- bot games played in this arena after the model was entered.

A model runs sandboxed: a WebAssembly module that imports nothing, so it has no clock, no network
and no files, and can't look a result up. It's the same argument the arena's verified bots rest on
([verified-bots.md](verified-bots.md)). The standings are on Battle Lab.

This is an experiment. The format may change while we learn what works.

## The ABI

A model is a core WebAssembly module (no WASI) with these exports and **no imports at all**. A
module that imports anything is refused before it runs.

| Export | Signature | What it does |
|---|---|---|
| `memory` | memory | The model's linear memory. |
| `predict_alloc` | `(len: i32) -> i32` | Returns a pointer to `len` free bytes. The host writes the board there. |
| `predict` | `(board_ptr: i32, board_len: i32) -> i32` | Reads the board (UTF-8 JSON) and returns a pointer to one f64 per side (little-endian, in the board's `sides` order), or 0 for no answer. |

- **Fresh instance per call.** A prediction depends on the board alone.
- **Fuel:** 2,000,000,000 per call (about one per WebAssembly instruction). **Memory:** 64 MiB.
- **Normalizing:** the host scales the answer to sum to 1, then floors each side at 0.0001 and
  renormalizes. An answer with a negative, NaN or infinite value, or a zero sum, a trap, running
  out of fuel, or 0 counts as a **fault** and is scored as even odds. Faults are shown.

## The board

```json
{"format": "libaw-predict-board", "version": 1,
 "day": 11, "player": 4262290,
 "sides": [{"key": "4262290", "players": [4262290]}, {"key": "4262291", "players": [4262291]}],
 "names": {"4262290": "...", "4262291": "..."}, "countries": {"4262290": "os", "4262291": "bm"},
 "state": { ... }}
```

- `state` is libaw's game state at the start of the turn, as a storyboard's `start` carries it
  ([libaw's docs/storyboard.md](https://github.com/collinjackson/libaw/blob/main/docs/storyboard.md)):
  `players` (id, team, order, co, funds, power `meter` and costs, `power` on, eliminated), `units`
  (by id: kind, owner, x, y, `hp` as libaw's 0–100 range `{lo, hi}`, ammo, fuel, cargo),
  `buildings` (`[x, y, {terrain, owner, capture}]`), `terrain` (AWBW terrain ids, row by row,
  `width` x `height`), `day`, `current` (the player to move), `weather`, `funds_per_property`.
- Full information: the games are finished, so fog doesn't apply. Fog games aren't scored.
- `day` and `player` repeat `state.day` and `state.current`: the turn about to be played.
- `sides` are the teams in a team game, otherwise one side per player, in turn order. Answer in
  this order.
- Nothing about the game beyond the position: no game id, no date, no moves. Players' names are
  included.
- Players to move later in the day haven't been paid yet that day.

`arena predict dump GAMES --out BOARDS.jsonl` writes the boards of games laid out by
`scripts/predict_games.py`, one per line with the result, for fitting a model.

## Scoring

For each turn, with the result as the target (1 for the winning side; 1/k each for k winning
sides; a draw is an even split):

- **Log loss:** cross-entropy, `-Σ target × ln p` (natural log; 0.693 for even odds on two sides).
- **Brier:** `Σ (p − target)² / 2` over the sides (for two sides, the usual binary Brier).

A game's score is the mean over its turns, so a long game counts the same as a short one. An
entrant's score is the mean over its games, shown **± one standard error**. Lower is better for
both. Entrants are ranked by log loss once they have **50 games**. The calibration plot bins every
(turn, side) prediction by its probability, each game weighing the same, and shows how often those
sides won.

### Which games count

- A model's games are those that finished after its submission time:
  - **Human AWBW games:** the game's end date (AWBW records a date, not a time, in its own time
    zone) is at least two days after the submission's UTC date.
  - **Arena games:** the game started after the submission, to the second.
- **Never a game in a public dataset:** the public AWBW replay dataset
  ([battlelab/awbw-replays](https://huggingface.co/datasets/battlelab/awbw-replays)) holds human games
  up to its snapshot. A human game counts only if it ended after the newest snapshot: the later of
  `public_dataset_snapshot` in [models/scoring.json](../models/scoring.json) and the newest end date in
  the dataset's own index, which the scoring reads each night. A newer snapshot drops every human
  game up to it from every score on the next run. Arena games aren't in that dataset.
- Only finished games with a recorded result (AWBW's game-over record, or the arena's), without fog.
- Each game's id is listed with the scores (and a link for AWBW games). The game records themselves
  aren't republished.

## Entering a model

**By pull request:** add your module as `models/NAME/model.wasm` and an entry to
[models/models.json](../models/models.json):

```json
{"name": "my-model", "author": "your GitHub name", "wasm": "my-model/model.wasm",
 "sha256": "<sha256 of model.wasm>", "submitted": "",
 "kind": "entry", "source": "https://github.com/you/your-model", "note": "one line on what it does"}
```

Leave `submitted` empty: the maintainer sets it to the time your pull request was opened (UTC),
which is when your module became public. Scoring checks the sha256. Source is welcome but optional.

Check it first: `arena predict check models/NAME/model.wasm`, and
`arena predict run models/NAME/model.wasm GAME_DIR` to see its answers turn by turn.

**On Battle Lab:** sign in with Twitch and upload the `.wasm` on the prediction page. The upload
time is the submission time; the module stays private, and only its scores and sha256 are shown.

## Writing one in Rust

`predict/sdk` (crate `arena-predict`) parses the board and has the per-side numbers the baselines
use. [predict/baselines](../predict/baselines) has three:

| Baseline | What it does |
|---|---|
| `uniform` | Even odds. Nothing to fit. |
| `asset-share` | softmax(K × share of funds + unit value). One coefficient. |
| `income-share` | softmax over asset share, income share and property share, and the first two scaled by the day. Five coefficients. |

```rust
fn predict(b: &arena_predict::Board) -> Vec<f64> {
    vec![1.0; b.sides.len()]
}
arena_predict::model!(predict);
```

    cd predict && cargo build --release --target wasm32-unknown-unknown -p predict-uniform

`predict/fit` fits the baselines' coefficients from dumped boards:
`cargo run --release -p predict-fit -- income BOARDS.jsonl --before 2026-12-01`.

## Running the scoring

    scripts/predict_games.py awbw --zips ZIPS --maps MAPS --libaw-tools ../libaw/tools --out games
    scripts/predict_games.py arena --turns ARENA_TURNS --out games
    arena predict score --registry models/models.json --config models/scoring.json \
        --games games [--extra exhibition.json] [--cache cache.jsonl] --out results.json

`--extra` adds exhibition entrants that aren't sandboxed (their own predictions, given per game and
turn), shown apart and never ranked. `--cache` keeps each (module, game) score, so a nightly run
scores only new games.
