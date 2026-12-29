# Starter bot

A small learned bot for the [Arena](https://battle-lab-pi.vercel.app/arena), meant as a first
project for new bot authors. It learns to play by imitating people: it reads recorded Advance Wars
By Web games, and for every move a player made it learns to score that move above the other legal
moves. In a game it scores each of its legal moves with that network and plays the best one.

It is modest on purpose. It looks one move ahead and no further, it has no search and no
hand-written strategy, and its network is tiny (one hidden layer of 32 units). It beats the Arena's
simple example bots on the Arena's small map (results below), which says more about them than
about it. Making it better is the fun part.

You can train it on a laptop in an afternoon: the default run (3,000 games) took about 45 minutes
on two cores of an Apple Silicon laptop. Almost all of that is turning replays into training data;
the training itself takes under a minute (a few minutes on a slow machine).

## What's here

| File | What it is |
|---|---|
| `train.py` | The whole training run: download games, extract training data, train, write `model/weights.bin`, check it on games it never saw. numpy only. |
| `train.ipynb` | The same steps as a notebook, with explanations. |
| `features/` | The features (Rust): how a legal move is described as 95 numbers, and the network that scores it. The bot and the extractor share this code, so training sees exactly what the bot sees in a game. |
| `extract/` | Replays each recorded game in [libaw](https://github.com/collinjackson/libaw)'s engine and writes the training data (Rust). |
| `bot/` | The bot itself: a WebAssembly module for the Arena, with the trained weights built in. |
| `model/weights.bin` | Trained weights, so you can build and play the bot right away. |
| `match.py` | Plays the bot against another bot locally and counts wins, losses and draws. |
| `gen_tables.py` | Writes `features/src/tables.rs` (unit costs, base damage, terrain) from libaw's data. |

## Set up

You need Rust ([rustup](https://rustup.rs)), Python 3.9 or newer with numpy, and git:

    git clone https://github.com/collinjackson/libaw-arena
    cd libaw-arena
    rustup target add wasm32-unknown-unknown
    cargo build --release                      # the referee and the extractor
    python3 -m venv .venv && .venv/bin/pip install numpy

## Train it

    cd examples/starter-bot
    ../../.venv/bin/python train.py --games 3000

The games come from the public [AWBW replay dataset](https://huggingface.co/datasets/battlelab/awbw-replays)
on Hugging Face. `train.py` downloads its index and the monthly shards it needs (about 0.5 GB),
picks finished two-player games without fog or teams, most-played maps first, and unpacks them as
AWBW replay zips into `.cache/dataset/`. Replays don't include the map's terrain, so it fetches each
map once from AWBW, five seconds apart, and keeps it (about 30 maps for 3,000 games). Unpacking
the shards needs Python 3.14+, or `pip install zstandard`, or the `zstd` command.

Already have replays? Point `--data` at a folder with `index.jsonl`, `replays/<id>.zip` and
`maps/<maps_id>.json` (see the top of `train.py`):

    ../../.venv/bin/python train.py --data ~/awbw-replays --games 3000

`train.py` reads AWBW's replay zips with libaw's `tools/awbw_zip.py`; it uses a libaw clone next to
this repo if there is one, and otherwise clones libaw into `.cache/`. It writes
`model/weights.bin` and `model/train-report.json`, and ends with a check on 100 games it didn't
train on: how often its top move is the one the person made, out of every legal move.

Useful options: `--games` (more games, better imitation, more memory), `--hidden` (network size),
`--epochs`, `--jobs 2` (convert games on two cores), `--keep` (share of decisions kept; lower it
if memory is tight), `--reuse` (train again on the data the last run extracted, to try other
model settings without the slow step). With the defaults, 3,000 games need about 5 GB of memory; `--keep 0.1` needs less than half.

## Play it

Build the bot (the weights are built into it), then play it locally:

    cd bot && cargo build --release --target wasm32-unknown-unknown && cd ..
    python3 match.py --against ../../bots/out/greedy.wasm --games 100
    python3 match.py --against ../../bots/out/random.wasm --games 100

The other bots are the Arena's examples; build them first with `scripts/build_registry.py` from
the repo root (or `cargo build --release --target wasm32-unknown-unknown` in `bots/greedy` and
`bots/random`). `match.py` plays on the Arena's map, swaps who goes first every other game, and
prints the starter bot's wins, losses and draws with the standard error of its score.
`--mode fog` or `--mode high-funds` plays the Arena's other modes.

To watch one game, play it with the referee and open its storyboards in libaw's viewer (see the
[main README](../../README.md#try-it)):

    ../../target/release/arena play --map ../../maps/skirmish.json \
        --bot starter=bot/target/wasm32-unknown-unknown/release/starter_bot.wasm \
        --bot greedy=../../bots/out/greedy.wasm --out game.json

### How it does

The weights in `model/` were trained by `train.py` on 3,000 games from the dataset (416,741
decisions kept). On 100 held-out games it picks the move the person made 17% of the time, out of
every legal move (picking at random: 1.4%). Against the Arena's example bots on its map
(`maps/skirmish.json`), with luck seeds 0 to 99 and seats swapped every other game:

| Against | Standard | High Funds | Fog |
|---|---|---|---|
| random | 100-0-0 | 100-0-0 | 99-0-1 |
| greedy | 100-0-0 | 100-0-0 | 100-0-0 |
| baseline (40 games) | 40-0-0 | | |

(won-lost-drawn for the starter bot; draws are games that reach day 30.) For scale, greedy beats
random 70-2-28 and baseline beats greedy 23-11-6 on the same map. So the example bots are weak,
and one small map with deterministic bots makes the games much alike: these numbers say the
starter bot plays real moves, not that it plays well. People on AWBW are a different matter; it
looks one move ahead and copies its training games' habits.

## Enter it in the Arena

The Arena plays open bots as WebAssembly modules from your own public GitHub repo:

1. Copy this folder into a new repo, together with what it builds on: `bots/sdk` from this repo
   (or point `bot/Cargo.toml` at it by git), and keep `model/weights.bin`.
2. Build the module reproducibly, as [templates/bot](../../templates/bot) does with `build.sh`,
   publish it as a release asset, and note its sha256.
3. Add your bot at [battlelab.tv/bots](https://battlelab.tv/bots) with a link to its code, and we'll contact you about
   ranked games ([docs/submitting.md](../../docs/submitting.md)). A check plays it against the examples in
   every mode first.

Your bot's games and standings then show up on the
[Arena page](https://battle-lab-pi.vercel.app/arena). Please give it your own name, not
`starter-bot`, once you've changed it.

## Playing on AWBW

The Arena, which runs off AWBW, is the place for bot-vs-bot play. If you run a bot on AWBW
itself, please use an account marked as a bot, stay out of league and ladder play, and follow
AWBW's rules. AWBW is run by volunteers, so be kind to it.

## How it works

- **Data.** Each replay zip becomes AWBW turn records (libaw's `tools/awbw_zip.py`). The extractor
  replays every recorded action through libaw's engine (`awbw_actions::replay_turn`) and, before
  each one, asks the player's view the same questions the Arena answers a bot
  ([docs/bot-abi.md](../../docs/bot-abi.md)): the legal moves, units, buildings, game and terrain.
  It keeps the move the player chose plus 15 other legal moves drawn at random.
- **Features** (`features/src/lib.rs`), for each legal move: what kind of move it is and what the
  unit does at the end (wait, attack, capture, ...); the unit type; the tile it ends on (terrain,
  building, who owns it, defense); how far the move is; the unit's HP, ammo and fuel; how much
  closer it gets to the nearest enemy, enemy HQ and building it doesn't own; how crowded the tile
  is with enemies; for an attack, the target's HP, cost, terrain and the base damage both ways; and
  some numbers about the whole position (day, funds, army sizes and value, buildings owned). They
  describe a move; they don't say whether it's good. That's the network's job.
- **Model.** 95 inputs, 32 hidden units with ReLU, one score. It's trained with a softmax over the
  chosen move, the sampled ones (each sampled score gets log((n - 1) / 15) added, so 15 moves
  stand in for all n) and ending the turn, which is scored at every decision: one move among
  hundreds, it would rarely be sampled, and a model that never learned to rank it ends every turn
  at once. Adam, plain numpy.
- **Debugging.** `starter-extract explain model/weights.bin STATE.json` prints the model's top moves
  and scores for a position (`arena start --map ... --out STATE.json` writes one).
- **Play.** The bot asks the Arena for its position, scores every legal move and picks the
  highest. Ending the turn is one of the legal moves, so it learns when to stop too. Each move
  costs it a few million instructions, far inside the Arena's fuel limit.

## Ideas to make it stronger

- **More data and a bigger network.** Train on more games, keep more decisions (`--keep`), add
  hidden units or a second layer.
- **Better features.** Expected damage with terrain and HP, which enemy units could hit the tile
  next turn, capture progress, transport cargo, CO powers and the power meter, unit counts by type
  for builds. Add them in `features/src/lib.rs` (both sides use it) and retrain.
- **Learn from good players only.** Filter `index.jsonl` by ladder tier or rating, or weight the
  winner's moves more.
- **Look further ahead.** Score the position after each move (a value model) instead of the move
  itself, or plan a whole turn's moves together.
- **Learn from its own games.** Play it against itself or the examples and train on what won
  (reinforcement learning).
- **Fog.** The data is from games without fog; the Arena also plays fog games, where the bot only
  sees what its units see.

## License

MIT or Apache-2.0, like the rest of this repo. The game tables come from libaw's data; the replay
data isn't part of this repo.
