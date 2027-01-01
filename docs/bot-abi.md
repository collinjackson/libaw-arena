# Writing an arena bot

An arena bot is a WebAssembly module. For each action the referee asks it to pick one of its
seat's legal actions, and the bot answers with an index into the legal list. While it thinks it
can ask the host about its own view of the game. Answers are fixed-size binary records that the
bot reads in place, so there is no JSON to parse. That keeps the bot's fuel, and a private bot's
proving cost ([proofs.md](proofs.md)), for deciding.

The examples in `bots/` are Rust; `bots/sdk` (crate `arena-bot`) is the Rust side of
everything below, and [templates/bot](../templates/bot) is a starting point. Any language that
compiles to a core WebAssembly module with these exports will do.

## The sandbox

- **Imports:** only `libaw.ask`. A module that imports anything else, WASI included, is refused
  before it plays. So a bot has no clock, no randomness, no files and no network: given the same
  position it gives the same answer, which is what makes games replayable.
- **Fuel:** each decision gets a budget of 2,000,000,000 fuel (about one per WebAssembly
  instruction), the same on any machine. It pays for everything the decision does: instantiating
  the module (a `start` function, data and global initializers), `arena_pick`, and the host's
  work answering each `ask` ([What things cost](#what-things-cost)). A bot that runs out ends its
  turn.
- **Fuel for a whole league game:** 1,000,000,000,000 (one trillion) for all its decisions together. The first open bot to use
  more loses, right after that decision ([observations.md](observations.md#the-referee-record-libaw-arena-referee-record-v1)).
  [See what yours uses](#see-your-bots-fuel).
- **Memory:** 64 MiB.
- **No memory between decisions:** every `arena_pick` call runs on a fresh instance, so a
  decision depends only on the position. That's what lets a private bot prove a single
  decision on its own ([proofs.md](proofs.md)).
- **Faults:** a trap (out of fuel, a panic, a bad pointer) or a pick that isn't in the list ends
  the bot's turn and counts as a strike. The game goes on.

## Determinism

A module computes the same answer from the same view on any machine, which is what lets anyone
re-execute an open bot's games (`arena rerun --bots`, [verified-bots.md](verified-bots.md#verifying-the-referees-record)).
The referee pins what could otherwise differ:

- **wasmtime 50.0.1 exactly** (`crates/arena/Cargo.toml`), so the fuel each instruction costs, the
  accepted proposals and the code generator don't move with an update. A version change is made
  between seasons and says so.
- **The same libaw commit** in the referee and in `arena rerun` (this repo's `Cargo.lock`; a record names
  its own as `libaw`). A bot pays by the byte for `VIEW`, which can grow with libaw, so a decision's fuel
  compares only on the same commit.
- **Data segments copied, never mapped** (`memory_init_cow(false)`): mapped, they are free on Linux, and
  on a Mac they cost fuel by the byte with padding to its memory page. Copied, they cost their own size.
- **NaN canonicalization on:** every float operation that makes a NaN makes the canonical one
  (`0x7fc00000`, `0x7ff8000000000000`), where x86-64 and aarch64 would otherwise give different
  bits.
- **Relaxed SIMD deterministic:** the relaxed-SIMD instructions take the deterministic lowering
  their proposal defines, not each CPU's fastest. These two are the settings wasmtime's own
  record-and-replay requires.
- **The wasm stack limit fixed at 512 KiB.** How much native stack a wasm frame takes depends on
  the CPU architecture, so a bot recursing near the limit could trap on one machine and not
  another. The referee and its rerun are x86-64; don't recurse near the limit.
- **No threads, no GC, no clock, no randomness:** the runtime is built without them, and the only
  import is `libaw.ask`.

## Exports

| Export | Signature | What it does |
|---|---|---|
| `memory` | memory | The bot's linear memory. |
| `arena_alloc` | `(len: i32) -> i32` | Returns a pointer to `len` free bytes. The host writes its answers there. |
| `arena_pick` | `(seat: i32) -> i32` | Picks the next action: an index into the `LEGAL` answer, or -1 to end the turn. |

## Import

| Import | Signature | What it does |
|---|---|---|
| `libaw.ask` | `(kind: i32, arg: i32) -> i64` | Asks the host a question about the seat's own view. The answer is written into memory from `arena_alloc`; the return value packs its pointer (high 32 bits) and length (low 32). |

## Answers

All numbers are little-endian. A list starts with its count (u32), then that many records of a
fixed size. Positions are (x, y) bytes; 255 means none. Player ids are u32; 0 means none.

| Kind | Answer |
|---|---|
| 0 `LEGAL` | The legal actions, 20 bytes each: kind (0 end turn, 1 move, 2 build, 3 power); then, for a move (0 wait, 1 attack, 2 capture, 3 load, 4 join, 5 supply, 6 repair, 7 unload, 8 attack a pipe seam (only in games that allow it), 9 hide, 10 unhide, 11 launch, 12 delete); unit type (the moving unit's, or what's built; for a power, 1 CO power, 2 super power); path length; unit id (u32); from x, y; to x, y; target x, y; cargo id for an unload (u32); 2 reserved. |
| 1 `UNITS` | Every unit the seat can see, 16 bytes each: id (u32), owner (u32), type, x, y, HP shown (1–10), ammo, fuel (both capped at 255), flags (1 moved, 2 carried, 4 dived, 8 stunned), 1 reserved. |
| 2 `BUILDINGS` | Every building, 8 bytes each: x, y, terrain id (u16), owner (u32). |
| 3 `GAME` | Width, height (u16 each), day, the seat to move (u32 each), then the players, 16 bytes each: id, funds, power meter (u32 each), turn order, eliminated, power on (0 none, 1 CO power, 2 super), 1 reserved. |
| 4 `TERRAIN` | Every tile's terrain id, row by row (u16 each, no count). |
| 5 `VIEW` | The whole view as libaw's `State` in [postcard](https://docs.rs/postcard), for a bot that brings libaw's engine. It decodes with the libaw commit in this repo's `Cargo.lock`; pin the same one. |
| 6 `BASELINE` | libaw's baseline policy's pick for this position, as an index into `LEGAL` (u32; 0xFFFFFFFF to end the turn), worked out by the host. |

Unit types are numbered alphabetically (not in the order of libaw's `data/units.json`): 0 APC, 1
Anti-Air, 2 Artillery, 3 B-Copter, 4 Battleship, 5 Black Boat, 6 Black Bomb, 7 Bomber, 8 Carrier,
9 Cruiser, 10 Fighter, 11 Infantry, 12 Lander, 13 Md.Tank, 14 Mech, 15 Mega Tank, 16 Missile, 17
Neotank, 18 Piperunner, 19 Recon, 20 Rocket, 21 Stealth, 22 Sub, 23 T-Copter, 24 Tank.

Terrain ids are AWBW's. The legal list is libaw's `legal_actions` on the seat's view, in libaw's
order, and the index a bot picks refers to that decision's list.

## In Rust

```rust
use arena_bot::{ATTACK, END_TURN, KIND_MOVE};

fn pick(_seat: u32) -> i32 {
    let legal = arena_bot::legal();
    legal.iter().position(|a| a.kind == KIND_MOVE && a.then == ATTACK).map_or(END_TURN, |i| i as i32)
}
arena_bot::bot!(pick);
```

Build with `cargo build --release --target wasm32-unknown-unknown` (the crate type is
`cdylib`), then play it:

    arena play --map maps/skirmish.json --bot mine=target/wasm32-unknown-unknown/release/my_bot.wasm --bot greedy=bots/out/greedy.wasm --out game.json
    arena verify game.json

## See your bot's fuel

In a game you play yourself, `fuel` is each seat's total and every move has its own:

    arena play --map maps/skirmish.json --bot mine=my-bot.wasm --bot greedy=bots/out/greedy.wasm --days 30 --out game.json
    python3 -c "import json; print(json.load(open('game.json'))['fuel'])"

A small map uses less than the league's. For a league game, take its `record.json` and the opponent's
transcript or module, and run it again:

    arena rerun record.json --transcript 1=transcript-1.json --bots --bot 2=my-bot.wasm

It prints `seat 2: fuel N over its decisions, at most M in one` and how much of the limit that is. The four
open bots the league starts with were measured in 110 games on its five maps (2026-12-30): the
most in one game was 187 billion, by Counterpoint, under a fifth of the limit.

## What things cost

A bot's own code is what costs, in fuel here and in cycles when a private bot's turn is proven.
The host's answers are native code. One turn on a mid-game position (18 actions), in RISC Zero
cycles, with the turn prover ([libaw-zkbench](https://github.com/collinjackson/libaw-zkbench)'s
`turn` workload):

| Bot | What it does | Cycles |
|---|---|---|
| random | picks from `LEGAL` | 71M |
| greedy | scores every legal action against the enemy units | 282M |
| hinted | takes `BASELINE` | 387M |
| baseline | libaw compiled into the module, reading `VIEW` | 21.5B |

libaw's own work for the same turn is 28.9M. A bot that brings its own engine pays for running
that engine interpreted. Asking the host costs far less.

In the referee an `ask` costs fuel for the host's work, so no bot gets compute for free
(`crates/arena/src/bot.rs`, `ask_fuel`):

| Ask | Fuel |
|---|---|
| any kind, per call | 2,000 |
| `LEGAL`, `UNITS`, `BUILDINGS`, `GAME`, `TERRAIN`, `VIEW` | plus 32 a byte of the answer |
| `BASELINE` | plus 40,000 for each action in the legal list (each is simulated and scored) |

The rates are the host's time turned into the fuel a bot burns in the same time, rounded up.
Measured 2026-12-24 (`cargo run --release --example ask_cost`, on an Apple M-series Mac, over 574
positions of the example bots' games): the host's answers took 0.1 to 1.8 ns a byte (`VIEW` the
most) and about 100 ns a call, `BASELINE` 2.4 µs a legal action, and compute-bound bots ran at 12
(JakeMan) to 17 (Baseline) fuel a nanosecond, so 16 fuel per host nanosecond. A `LEGAL` answer of 200
actions costs about 130,000 fuel and `BASELINE` on 200 actions about 8 million, under half a percent
of a decision's budget. Charging asks and instantiation changed no example or registered bot's
moves: the 126 games of a round robin of all of them in every mode came out identical, with each
decision's recorded `fuel` higher by the asks' cost.
