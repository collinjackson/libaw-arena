# Canonical observations and the referee record

A verified seat's transcript commits to the SHA-256 of every observation the referee sent it
([verified-bots.md](verified-bots.md#verifying-a-game)). This page fixes what those bytes are, so
anyone can recompute them, and what the referee publishes so they can: the **canonical observation**
(`libaw-obs-v1`) and the **referee record** (`libaw-arena-referee-record` v1). `arena rerun` checks
a game with both ([Verifying the referee's record](verified-bots.md#verifying-the-referees-record)).

## The canonical observation, `libaw-obs-v1`

An observation is a function of the true game state, the seat, and three settings the referee
announces. Nothing else goes in: no map template, no usernames, no referee labels. The code is
libaw's [`obs` module](https://github.com/collinjackson/libaw/blob/main/crates/engine/src/obs.rs)
(`observation_bytes`), and [`crates/arena/src/obs.rs`](../crates/arena/src/obs.rs) here for `seams`. The referee sends these bytes as the request body, and the transcript
commits to their SHA-256.

The object:

| Field | Value |
|---|---|
| `obs` | `"libaw-obs-v1"` |
| `game` | the game id the seat was launched for (the loader refuses any other) |
| `player_id` | the seat, which is the player to move |
| `powers`, `dives` | the game's rules: CO powers on, Subs dive and Stealths hide |
| `banned`, `lab_units` | unit names, sorted, no repeats |
| `seams` | `true` in a game where units may attack Pipe Seams; absent in any other, so the observations of games without them are what they always were |
| `think_ms` | the time per decision, in milliseconds |
| `turn_ms` | the whole-turn budget in milliseconds, only when the game has one (absent otherwise) |
| `state` | the seat's view as an AWBW-style turn: libaw's `awbw::to_turn_json` of `fog::player_view(state, seat)`, with an empty template |

What the view leaves out, as `fog::player_view` defines it:

- **Fog of war:** enemy units outside the seat's vision, enemy cargo, enemy funds (shown as 0), and
  who holds a property out of sight and any capture under way on it (only an HQ keeps its owner).
- **Always:** dived Subs and hidden Stealths the seat can't see, an enemy Sonja's units' HP, and
  tomorrow's random weather.

In `state`, `gameState.terrain` is written from the view (columns of `{tiles_x, tiles_y,
terrain_id, terrain_name}`), `countries_code` is `""`, and `gameState.fog_array` is `[]` when the
view is partial (fog of war, or a concealed unit left out) and `""` otherwise. Reading the
observation back with libaw's `awbw::state_from` gives the view again; libaw's `tests/obs.rs`
checks it.

**Serialization: canonical JSON.** RFC 8259 JSON with:

- no whitespace between tokens;
- object members sorted by the UTF-8 bytes of their keys;
- integers only: decimal, no `+`, no leading zeros, no fraction or exponent (an observation
  holds no fractional numbers, and the encoder refuses one);
- strings escaped minimally: `\"` and `\\`, the short forms `\b \t \n \f \r`, `\u00xx` with
  lowercase hex for the other characters below U+0020, and every other character as its UTF-8
  bytes.

These are the rules of RFC 8785 (JCS) for documents without fractional numbers. An observation
is one line, and the loader passes it to the bot as it came.

A new version gets a new `obs` string; `arena rerun` refuses one it doesn't know.

## The referee record, `libaw-arena-referee-record` v1

For every game with a verified seat, the referee publishes a record next to the seats'
transcripts (a season's are at `arena-season/N/records/GAME.json` beside
`arena-season/N/transcripts/`). It is a claim: `arena rerun` trusts none of it, and checks every
part against the engine, the dice and the transcripts.

| Field | What |
|---|---|
| `format`, `version` | `"libaw-arena-referee-record"`, `1` |
| `game` | the game id, as in the seats' transcripts and launch settings |
| `obs` | `"libaw-obs-v1"`, or `"pre-canonical"` for a game played before canonical observations (below) |
| `think_ms`, `turn_ms` | the settings each observation announces |
| `seed`, `luck` | the game's seed and its dice (below): 64 hex digits for `"chacha20"`, a number for `"xorshift64*"` |
| `draw` | where the seed comes from (below): `secret`, `secret_sha256`, `chain`, `round`, `randomness`, `name`. In every league game from number 51 on |
| `max_days`, `day_limit` | the day limit and its rule: `"most-properties"` (after the last day, the team holding the most properties wins; a tie is a draw) |
| `clock` | only for a game with a time limit: `limit_ms` and `api_free_ms` (below) |
| `open_fuel` | only for a game with one: the fuel an open seat has for the whole game (below) |
| `seats` | by player id: `kind` (`verified`, `open` or `other`), the public `name`, the registry name |
| `start` | the start position as a libaw `State` (JSON), with the game's COs and rules applied |
| `moves` | every action applied, in order (below) |
| `result` | `winners` and `losers` (player ids), `reason` (`rout or HQ`, `day limit`, `time`, `fuel` or `no answer`), `day` |
| `final_state` | libaw's `view::state_hash` of the final state |

Each move:

| Field | What |
|---|---|
| `seat` | the player who moved: must be the player to move |
| `action` | the action applied, in the contract's action format |
| `decision` | for a verified seat, which of its requests this answers: its transcript entry. Requests are numbered from 0, one per action asked for, in order |
| `strike` | present when the seat's answer was replaced by the end of its turn: why (an illegal reply, a reply the referee never got, a late one) |
| `forced` | present when the referee ended a turn that reached 400 actions |
| `refused` | present when the engine refused an action the seat's view allowed; the referee then ended the turn |
| `fuel` | for an open seat in a game with `open_fuel`: what the decision took |
| `state` | `view::state_hash` of the state after the move |

**The time limit.** With a `clock`, a verified seat's time is the sum of its own thinking (`ms`) plus its bot
API's work (the sum of `api_ms`) over `api_free_ms`. Both numbers are in its signed transcript. After each move, if the game isn't over on the board and the seat that moved is past
`limit_ms`, that seat's team loses: `reason` is `time`, and the record stops there. A move that ends
the game counts however long it took. `arena rerun` does the same sum, so it fails a game that went
on past the limit and a loss on time that the times don't show. Bots aren't told their time left.

**The limit is published, not the referee's choice.** The league's rules are in
[`seasons/league.json`](../seasons/league.json), committed before the games they apply to are drawn.
`arena rerun` knows a league game by its number, which a verified seat signs, and fails it if its
`clock`, `open_fuel`, `max_days` or `think_ms` is missing or different. `--rules FILE` holds any other game to the
rules in FILE. For a game with no `clock`, the rerun says that it had no time limit.

**Seats without a limit.** A transcript of the first loader (`awbw-cs-transcript-v1`) signs no times, so
that seat can't lose on time. The rerun names each such seat, and fails a league game with one unless
the published rules name its commitment. A league game with a seat that is neither verified nor open
fails too.

**Open bots: a limit on fuel.** An open seat has no clock. Its limit for the whole game is `open_fuel`, the
WebAssembly work of all its decisions together, also from `seasons/league.json`. After each move, if the
game isn't over on the board and the seat that moved has used more, its team loses: `reason` is `fuel`.
Fuel doesn't depend on the machine or how busy it is, so `arena rerun --bots` runs the module again,
fails the record if any decision took other fuel than it says, and confirms the loss. Without `--bots` it
only adds up the record's numbers. The operator has a time limit on a whole game, for its own failures: a
game that reaches it is void and never a loss.

**No answer.** In a game with a `clock`, a verified seat whose bot stops answering loses at once:
`reason` is `no answer`, and the record stops before the move it owed. Its transcript shows that, signed:
`end` is `bot` (no reply in 150 seconds, or the bot exited) or `cap` (too many decisions). The rerun
fails such a loss with any other `end`. The second loader also signs the hash of the position that got no answer,
which the rerun recomputes: one that isn't the game's fails, and so does an unanswered position in a game that ended otherwise.

**Strikes for lateness.** A game with a `clock` has none, so the rerun fails one that struck a legal,
signed reply or a request without a reply. In a game without a `clock` it prints the signed time beside
each struck legal reply and counts those signed in under 120 seconds. That is evidence against the
referee but not proof, because the signed time leaves out the network.

**The dice.** `"chacha20"`: the ChaCha20 key stream ([RFC 8439](https://www.rfc-editor.org/rfc/rfc8439)) with the
seed's 32 bytes as the key, a nonce of 0 and the block counter starting at 0, read as 32-bit little-endian words. A roll in
lo..=hi, n values, takes the next word x: if x is under the largest multiple of n up to 2^32, the roll is `lo + x mod n`;
otherwise x is skipped, so every value is equally likely. A range of one value takes no word. The code is
[`crates/dice`](../crates/dice/src/lib.rs), on the `rand_chacha` crate.

`"xorshift64*"`, in league games up to number 50 and in the older seasons: seeded with the game's seed (0 counts as 1): `x ^= x >> 12;
x ^= x << 25; x ^= x >> 27; next = x * 0x2545F4914F6CDD1D` (64-bit). A roll in lo..=hi is `lo + next mod (hi - lo + 1)`.
Whoever sees enough of its rolls can work out the next ones, which is why no new league game uses it.

Every applied action rolls with the game's dice, except a forced end of turn and the end of turn after a refused action, which take
the low end of every range.

**Where the seed comes from.** When two bots are paired, we make a secret of 32 random bytes and publish its SHA-256,
`secret_sha256`, with the game. The game also gets the number of a [drand](https://drand.love) round that isn't out yet. The seed is the
SHA-256 of `libaw-arena/draw/SECRET/RANDOMNESS/NAME`, where SECRET and RANDOMNESS (the round's) are in lowercase hex and NAME is the game,
such as `league/51`. The record's `draw` has all of it. `arena rerun` checks that the secret is the one committed to, that the seed follows from it, and that NAME
is this game's. It reads no network, so it prints the round's randomness for you to compare with drand's.

- We can't choose the luck: the secret is fixed before the round comes out. A game played again keeps its seed.
- Nobody else can know it before the game is over. The round alone doesn't give it.
- **We can know it in advance.** Once the round is out, we have all we need to work out every roll of the game, also of a game with one of our own bots. Nothing
  in the record would show that we had.
- To check that the commitment came first, note the game's `secret_sha256` while the game is waiting. Battle Lab's
  [list of league games](https://battlelab.tv/league/api/live.json) has it from the pairing on. Nothing in the record proves when it was published.

**State hashes** are libaw's `view::state_hash`, over libaw's serialization of its `State`. They
locate the first divergence; they are tied to the libaw version the referee ran, so verify a game
with the libaw this repository pins in `Cargo.lock` at the time of the game.

## Pre-canonical games

The Arena rated pilot's games with a verified seat that were played before canonical observations sent each seat the body
every HTTP seat got then: an AWBW turn file built on the map's AWBW template (fields the engine
doesn't model, carried along from the template) plus referee-side fields. That body can't be
recomputed from public data, which is why the canonical format replaced it. Their records say
`"obs": "pre-canonical"`, and `arena rerun` checks everything about them except the observation
hashes: every action against the signed one, its legality, every state, the result, and the
signatures.

Their records were rebuilt after the games, by replaying each one from its seed, the seat's signed
transcript and its open opponent, whose WebAssembly bot is deterministic. Every rebuilt game
reached the published result. The operator also recomputed every pre-canonical observation with
the old format and its private template: each one hashed to what the seat signed. That last check
is the operator's word, not something you can check.
