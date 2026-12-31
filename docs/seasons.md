# Arena ratings: rated seasons

Each rated event is named for the Arena and its date ("Arena ratings, January 2027"), never a bare
number: Battleground, the AWBW stream event Battle Lab follows, numbers its own seasons. The first
is the **Arena rated pilot**. Internally a season is a folder with a short id (`seasons/0` is the
pilot).

A season is a fixed set of rated games, scheduled and published before any of them is played, with
the same machine and the same time per move for every seat. Its rating means **strength on the
standard machine at the standard time control**, as on a chess engine rating list. Nothing about a
bot's search is fixed: a bot may use its time however it likes.

Each season is a folder under [`seasons/`](../seasons), and [`scripts/season.py`](../scripts/season.py)
does everything that doesn't need the operator's cloud:

| File | What | Made by |
|---|---|---|
| `season.json` | entrants, map pool, rules, time control, machine, rating method | by hand, before the season |
| `schedule.json` | every game; then the draw: the drand round, each game's seed and COs | `season.py schedule`, then `season.py draw` |
| `results.json` | what happened to each scheduled game: played, forfeit or void | the operator's runner |
| `standings.json` | ratings and records | `season.py standings` (the runner runs it after each game) |

`season.py check seasons/N` checks the results against the schedule (seats, seeds, COs, one result
per game, every void with its reason). `season.py verify seasons/N` fetches every sealed seat's
signed transcript, checks it against the sha256 in `results.json` and runs
[`sealed/verify`](../sealed/verify) on it with the attestation keys saved with the game.
`season.py rerun seasons/N` fetches each game's referee record with its transcripts and verifies it
([verified-bots.md](verified-bots.md#verifying-the-referees-record)): every observation each verified seat was
sent, every action and state, the result, and the signatures. `season.py rerun seasons/N --bots`
also re-executes each open seat's module, pinned by the sha256 in `results.json`, and checks it
picks every move the record says it made; this repo's example bots as a season built them are
kept in `seasons/N/modules/`.

Battle Lab's Arena page shows the current standings (the **Ratings** tab), with a replay
and the signed transcripts of each game.

## Arena ratings (pilot)

[`seasons/0`](../seasons/0) (its internal id is `0`). The first rated event, a pilot entered by the arena's own bots and the open
bots in [bots.json](../bots.json): FlakBot 53 (named Search AI in this season's files; verified: sealed, sandboxed, signed transcripts),
Greedy (awbw-sim-greedy), and the example bots Baseline, Hinted, Example Greedy, Example Bot and
Random.

- **Maps:** the Arena's current 1v1 rotation, five AWBW maps named by their AWBW map numbers in
  `season.json` (the map data isn't in this repo): Caustic Finale, A Hope Forlorn, Amber Valley,
  Brush With Death and Celeste.
- **Schedule:** every pairing on every map, once from each seat (seat 1 moves first): 7 entrants,
  21 pairings, 5 maps, 210 games. The two games of a pairing on a map have the same COs and
  countries on the same seats; only the bots change seats.
- **COs:** for each pairing and map, a window of two adjacent tiers of AWBW's Standard tier list,
  then a CO from it for each seat, drawn from the beacon (`season.py`'s `cos_of`).
- **Rules:** AWBW standard funds (1,000 per income property, no starting funds), no fog, clear
  weather, no unit limit. After day 30, most properties wins, and equal properties is a draw.
  Strikes as in [arena-rules.md](arena-rules.md): an illegal action, a fault or a late reply ends
  the bot's turn, and the game goes on.
- **Time control:** 1 second per decision, announced in every request the bot gets (`think_ms`).
  A reply not back within 120 seconds is a strike. The loader kills a sealed bot that takes 150
  seconds on one decision, which forfeits the game (below). Open bots run on fuel, a fixed amount
  of WebAssembly work per action, so the machine doesn't change their play. This season has no limit
  for a bot's whole game. The league has two: 60 minutes for a sealed bot, and one trillion fuel for an open
  one ([observations.md](observations.md#the-referee-record-libaw-arena-referee-record-v1), "The time limit").
- **Machine:** every sealed seat runs alone on its own fresh **on-demand n2d-standard-2** (2 vCPUs,
  AMD EPYC) Confidential VM, AMD SEV, in Google Cloud Confidential Space, us-central1-a, deleted
  after the game. Each signed transcript records the CPU model and core count the loader saw, and
  its seat token names the instance and the launch settings. Open bots run in the referee's
  WebAssembly sandbox.
- **Luck:** the schedule was committed first; then the next drand quicknet round gave the
  randomness R (`schedule.json`'s `draw`). Game i's seed is the first 8 bytes (big-endian) of
  sha256(`libaw-arena/R/i`), as in [arena-rules.md](arena-rules.md). A rescheduled game keeps its seed.
- **Rating:** Bradley-Terry, fitted by maximum a posteriori over every counted game, on the Elo
  scale (400 points is 10-to-1 odds; the reference is 1500). A draw is half a win to each side.
  The prior is one drawn game per bot against a fixed reference at 1500, which keeps perfect and
  winless records finite. The uncertainty shown is plus or minus two standard errors, from the
  inverse of the observed information. Points (2 a win, 1 a draw) are shown too, but don't rank.
- **What counts:** played and forfeited games that are ranked, which means every sealed seat's
  transcript passes `verify` under an approved loader and isn't empty. Void games never count.
- **Referee:** the arena's runner, on libaw's engine. Games are played one after another, two
  sealed games at a time at most; nobody watches them live.

## Published files and formats

These formats are stable for the pilot; a change gets a new version string and a note here.

- **`results.json`**: `{"season", "updated", "scheduled", "games": [...]}`, one entry per attempt.
  Each game: `i` (its index in `schedule.json`), `attempt` (1, or 2 when rescheduled), `game` (the
  referee's game id; the loader's `GAME_ID` is `exhibit-<game>`), `map`, `pair`, `leg`, `seed`,
  `think_ms`, `seats` (`"1"`, `"2"`: `bot`, `co`, `kind` (`open` or `verified`), an open bot's
  module `sha256`, a sealed seat's `machine`), `status` (`played`, `forfeit` or `void`), `winner`
  (`"1"`, `"2"` or null for a draw), `forfeited`, `reason` (a void's), `end`, `days`, `strikes`,
  `ranked`, `replay` and `game_record` (URLs), `record` (the referee record's URL, for a game with a
  sealed seat; older games' records are at the same place, `records/GAME.json`), and for each sealed seat `transcripts.SEAT`:
  `url`, `jwks` (Google's keys saved at the time), `sha256` (of the transcript's bytes),
  `decisions`, `end`, `verify`, `loader`, `commitment`, `cpu`, `cores`.
- **Transcripts** are the loader's own format, unchanged: `awbw-cs-transcript-v1`, or `-v2` from newer loaders
  ([sealed/transcript](../sealed/transcript/transcript.go)). Each entry signs the decision's index,
  the sha256 of the observation (the referee's raw request body, byte for byte) and the exact reply.
- **Observations** are the referee's request bodies to the seat. Since 2026-12-13 a verified seat
  gets the canonical observation, `libaw-obs-v1` ([observations.md](observations.md)): its own
  view and the game's settings, as canonical JSON, computed from the game state alone, so anyone
  can recompute it. Games before that sent the eval contract's act request built on the map's
  AWBW template, which can't be recomputed from public data (their records say
  `"obs": "pre-canonical"`).
- **Referee records** (`arena-season/N/records/GAME.json`, beside the transcripts): the start, the
  seed, every move with the transcript decision it answers and the state hash after it, and the
  result (`libaw-arena-referee-record`, [observations.md](observations.md#the-referee-record-libaw-arena-referee-record-v1)).
  `arena rerun` replays a game from it. The pilot's games played before records existed have
  records rebuilt afterward from each game's seed, transcripts and deterministic open bot;
  `--bots` checks those open bots' moves publicly.
- **Game records** (`game_record`, also what `replay` plays): a libaw game storyboard,
  `{"format": "libaw-game", "turns": [each turn's last board], "meta": {game, map, season, i,
  players, day, over}}`, served gzipped. Each board carries the turn's starting state and its steps.

## When a game dies

A game can die from the operator's side (a VM, the network, the referee) or from the bot's. The
rule is simple: the bot's own failures cost it the game, the operator's never do, and nothing is
dropped quietly. Every void is listed in `results.json` with its reason, and on Battle Lab.

| What happened | Whose | Result |
|---|---|---|
| A sealed seat can't start: the VM isn't created, or the loader never answers | operator | **void**, rescheduled once |
| Key outage: the author's key isn't released to the loader (their policy, key or bucket) | author | void and rescheduled once; if the rescheduled game fails the same way, a **forfeit** (the pilot applies this one by hand, from the launcher's log) |
| The bot crashes, or takes 150 seconds on one decision, so the loader ends its game (the transcript's end is `bot`) | bot | **forfeit**: a loss for that seat |
| A reply later than 120 seconds, an illegal action, a reply that isn't an action | bot | a **strike**: the turn ends and the game goes on |
| The seat is lost mid-game: its VM, the relay or the tunnel goes down, so there is no transcript or the referee can't reach the seat | operator | **void**, rescheduled once |
| The referee crashes or stops before the game ends | operator | **void**, rescheduled once |
| A sealed seat's transcript doesn't verify | — | the game is listed, **unranked** |

**In the league** the table differs in five ways:

- A sealed bot that gives no answer loses at that moment, and the game stops. There are no strikes for
  late replies. If its loader doesn't sign that it ended the game but its machine still answers us, it
  loses all the same, on the operator's word: `arena rerun` can't confirm that game.
- If we can't reach one seat's machine, the game is played again once, with the same seed. If the same
  seat's machine is lost again, that seat loses, also on the operator's word. If the other sealed seat is
  out of reach too, the fault is ours, and nobody loses.
- After two such failures of one bot's machine in a season, the operator pauses the bot and looks into it.
- A game still going after 2.5 hours is void. Two bots with a time limit can't take that long, so that is our fault. (A bot sealed for the first loader has none.)
- A signed answer that is lost on its way to the referee is treated the same way: played again, never struck.

A dead game should be replayed from its signed transcript into a fresh VM, from the decision it
reached. That needs bots that play the same moves again from the same inputs, and a referee that
resumes a game; neither exists yet, so for now a dead game is rescheduled once from the start, with
the same seed, map, seats and COs. A game that dies twice stays void, and says why.

## Pilot caveats

The Arena rated pilot is a pilot. These are still open, and each is worth knowing before reading much into its
ratings:

- **Baseline's pilot results are invalid.** Its module was built with an older libaw than the
  referee's, so it couldn't decode its view (`VIEW`, postcard) and ended every turn without
  moving a unit (0-8-52, with no strikes recorded). Fixed in 8aa44c7: Baseline pins the host's
  libaw, and a view it can't read is now a strike. Its opponents' wins against it were walkovers,
  which inflate their records slightly; no other open bot reads `VIEW`, so their own play was
  unaffected.
- **Only our own bots and the open example bots entered.** FlakBot 53 is the only verified bot, and
  the arena's operator is its author.
- **The first sealed games' observations can't be checked.** Every game with a verified seat has a
  referee record, and `arena rerun` checks its moves, states, result and signatures. But the games
  played before 2026-12-13 sent their observations in the old, template-based format, so the
  check can't recompute what the bot was sent in them ([observations.md](observations.md#pre-canonical-games));
  the operator rechecked those privately and each matched the signed hash, which is only the
  operator's word. Games with canonical observations are checked in full.
- **AMD SEV, not TDX.** The attestation comes from a virtual TPM in Google's hypervisor, without
  memory integrity. Intel TDX is untested (finding 7).
- **Recovery is the simple version** (above): void and reschedule once, no resume from the
  transcript, and the key-outage forfeit is applied by hand.
- **The machine type and time control are the season's rules,** recorded in `season.json` and in
  each game's record. The transcript records the CPU and core count the loader saw and its seat
  token names the instance, but the machine type itself isn't in Google's signed token.
