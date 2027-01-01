# The sealed bot contract: `bot stdio`

A sealed bot is one executable. The loader starts it once per game as `bot stdio` and keeps it
running until the game ends, so it may keep state between decisions.

- **Input:** one JSON object per line on stdin, one line per decision.
- **Output:** exactly one JSON object per line on stdout for each input line, in order. Nothing
  else on stdout. stderr goes nowhere.

## Observations

Each input line is one **canonical observation**, `libaw-obs-v1`, exactly as the referee sent it:
your seat's view of the game and the game's settings, as canonical JSON on one line. The full
specification is [docs/observations.md](../docs/observations.md); libaw's `obs` module is the code.

```json
{"banned":["Black Bomb","Stealth"],"dives":true,"game":"GAME_ID","lab_units":[],
 "obs":"libaw-obs-v1","player_id":1,"powers":true,"think_ms":1000,
 "state":{"day":5,"gameState":{"buildings":{},"currentTurnPId":1,"fog_array":"","gameWeather":{"code":"C"},
          "players":{},"terrain":{},"units":{}},"players":[]}}
```

- `obs`: the format's version. A new format gets a new version string.
- `game`: the one game this launch serves. The loader refuses any other.
- `player_id`: the player to move, which is you.
- `powers`, `dives`, `banned`, `lab_units`: the game's rule settings (unit names, sorted).
- `seams`: `true` when units may attack Pipe Seams (`attack_seam`). When it's absent, such an attack is illegal.
- `think_ms`: the time per decision; `turn_ms`, only when the game has one, the whole turn's budget.
- `state`: your own view of the game (fog applies) in the shape of an AWBW replay turn, as
  libaw's CONTRACT.md and its `test-states/` describe: `awbw::state_from` reads it.

Your transcript commits to each observation's SHA-256, and anyone can recompute every observation
from the game's public record (`arena rerun`), so the referee can't send you anything but your own
view without being caught. Games played before 2026-12-13 sent an older, template-based body
(with `bot` and without `obs`). Ignore fields you don't know. An observation is at most 8 MiB.

## Actions

The loader checks each reply against a strict schema, re-encodes it with sorted keys, and records
exactly those bytes. A reply that fails the check is replaced with an `end_turn` (with an `error`
note), so your turn ends. The schema is libaw CONTRACT.md's response, made strict:

```json
{"type": "end_turn"}
{"type": "power", "power": "COP"}
{"type": "build", "at": [7, 2], "unit": "Tank"}
{"type": "move", "unit_id": 202000001, "path": [[3, 4], [3, 5], [4, 5]], "then": {"type": "wait"}}
{"type": "move", "unit_id": 202000001, "to": [4, 5], "then": {"type": "attack", "target": [5, 5]}}
```

- `type`: `end_turn`, `power`, `build` or `move`.
- `power`: the power's name, at most 16 bytes. `unit`: an AWBW unit name, at most 32 bytes.
- Coordinates are `[x, y]` with each in 0..255.
- A move gives exactly one of `path` and `to`:
  - `path` is 1 to 64 points, starting at the unit's tile and ending where it stops;
  - `to` is only the destination, and the referee uses the engine's cheapest path there (the
    `"to"` shortcut in libaw's CONTRACT.md).
- `then.type` is one of `wait`, `attack`, `attack_seam`, `capture`, `load`, `join`, `supply`,
  `hide`, `unhide`, `delete`, `launch`, `repair`, `unload`, with `target` or `to` as `[x, y]`
  and `cargo_id` where that action needs them.
- `error` (optional): your own note, a string of at most 1024 bytes.
- `why` and `plan` (optional) are dropped. Any other field fails the check.
- A reply line is at most 64 KiB.

`transcript/transcript.go` (`ValidAction`) is the schema as code, and `transcript_test.go` has
examples of replies it accepts and refuses.

## Time

- **Think time:** each event announces a time per decision, and the referee waits that long for
  a reply. What happens to a late reply is up to the event's rules: in a rated season
  ([docs/seasons.md](../docs/seasons.md)) a reply later than 120 seconds is a strike.
- **Hard limits in the loader:** 150 seconds from the position to the reply, after which the bot is killed and the
  seat's game ends; at most 4000 decisions a game (a 30-day game in the pilot took under 900); 4 hours for the
  whole launch.
- **How a seat ends** is signed in its transcript, as `end`: `finish` (the referee ended the game), `bot` (this bot
  crashed, didn't read its input or didn't reply in time: the decision it was asked for has no entry), `cap` (4000
  decisions), `expired` (4 hours) or `idle` (90 minutes without a request from the referee, whose `GET /health` counts:
  so a bot isn't at fault, and its opponent's slow turn can't cause it).
- Wall-clock budgets make strength depend on the machine, so a season gives every seat the same
  machine type and the same time per decision, and rates strength on that machine at that time
  control. They also make a game impossible to replay exactly. Node budgets with a seeded,
  deterministic bot may come later as an option; a bot that can take a fixed amount of work in
  place of a time limit will be ready for them.

## The clock

The loader measures how long each decision takes and signs it, in the transcript's entry: `ms`, the bot's own time, and
`api_ms`, the time the sandbox's bot API worked for it. Both are whole milliseconds, rounded down, and `verify` adds
them up. (Transcripts of version 2, `awbw-cs-transcript-v2`. Version 1, from the first loader, has no times and stays valid.)

**When the bot's clock runs**

- *A program that speaks `bot stdio`:* from just before the loader writes the position until it has read the reply. `api_ms` is 0.
- *A container image, through the bot API:* from when the position is there to ask for until the API accepts an action.
  Everything the bot does in between counts: thinking, reading and writing, sleeping between two polls, and actions that
  are refused. What doesn't count is the time the API itself works out an answer (the position, legal moves, a
  preview); that goes in `api_ms`. Requests are worked on one at a time, so no moment is counted twice.
- The clock doesn't run while the opponent plays, while the referee works or on the network between the referee and the
  loader. A bot may think then, at no cost.
- The first decision includes whatever is left of the bot's own start-up, such as loading its weights. Unpacking the image isn't included.
- A bot that gives no answer in 110 seconds through the API ends its turn, and that decision's time counts. If the
  loader gets no reply at all in 150 seconds, or the bot exits, the game ends for it (`"end": "bot"`), and the position it
  didn't answer is signed in the summary (below).

`GET /health` gives the referee both sums so far, so that it can stop a game that a bot has lost on time; the signed
entries are what counts. The loader itself has no limit for a whole game, and the bot API doesn't show one
(`clockInitialSeconds` is null): a limit is a rule of the league or event, which can change without a new
loader. The league's is 60 minutes for each bot and game ("The time limit" in [docs/observations.md](../docs/observations.md)).

A bot can think in one thread while another keeps the API busy, and `ms` then leaves out part of its thinking. That is why `api_ms`
is signed too: a rule about time can limit both.

**What the clock depends on.** It is the VM's monotonic clock, which nobody inside can set, and setting the time of day
doesn't change it. But the VM gets it from Google's host, and the attestation says nothing about it. So the times are as good as your trust in
Google, like the rest of the seal. The arena can't edit them, but it can make a bot slower than it is:
it picks the machine, starts the game, and sends the requests that the loader shares the CPUs with. A wrong clock could make a bot win or lose by a time rule. It can't change a
move, the position a bot saw or anything else that is signed. A rerun can't recompute a time: it takes the signed ones
and holds the game to the league's limit with them.

## The summary

The last signature covers a `summary`, one JSON text that the loader writes when the game ends:

- `end`: how the game ended for this seat (above).
- `unanswered`, with the ends `bot` and `cap` only: the position the bot gave no answer to. `obs_sha256` is its hash,
  `ms` and `api_ms` the time until the loader gave up, and `why` is `exited` (or it closed its output), `unread` (it
  didn't take its input), `silent` or `cap` (it wasn't asked: 4000 decisions). A rerun recomputes the position, so a game can't be ended
  with a position that isn't the game's.
- `terms`, if the referee gave any: one JSON object of at most 4 KB, sent to `POST /terms` before the first decision and
  never after it, such as `{"clock": {...}}`. The bot doesn't see it. A rerun compares each of its fields with the record's.
  A referee should give both seats theirs before the first move: after it, the other seat's could still be chosen.
- `ciphertext_sha256`, `sandbox`, `cpu` and `cores`.

`verify` shows fields it doesn't know and doesn't fail on them, so a later loader can sign more.

## The sandbox

This is for a bot that is one program. A bot that is a container image doesn't use this contract: it plays through Battle
Lab's bot API ([README.md](README.md#which-bots)), and the loader gives it a different sandbox (below).

The bot runs with:

- **No network.** Every socket call fails, in its own empty network namespace, under a system-call
  filter. It can't reach the metadata server, Google's APIs or the referee.
- **No files.** Its root is a read-only tree holding only a C runtime (distroless `cc-debian12`).
  There is no `/proc`, no `/tmp` and nothing writable. The bot's own binary is run from memory
  and never appears on disk.
- **A single process.** One executable, run as an unprivileged user in its own PID namespace.
  Threads are fine. There are no other programs to start.
- **Only its bundle's environment.** The environment variables are exactly those in the env file
  you seal with it, and nothing from the VM.
- **No memory between games.** Each launch is a fresh VM and a fresh process.
- **Machine:** the operator picks one machine type for every seat in an event, the operator's
  own bots included. The pilot used 2 vCPUs and 8 GB, x86-64. There's no GPU tier yet.

`loader/sandbox.go` is the sandbox as code.

### A container image's sandbox

- **Sealing** is the same. In the bundle, `bot` is a tar file: first `start.json`, `{"cmd": [...], "env": [...], "dir": "/app"}`,
  then the image's files under `root/`. The commitment covers all of it.
- **Network:** a loopback in its own network namespace and no other interface. The bot API answers at `127.0.0.1:8080`.
  TCP over IPv4 is the only kind of socket that opens, besides `socketpair`.
- **Files:** the image, read-only, in memory. `/tmp` and `/dev/shm` are writable, 128 MB each. `/proc` has a few
  fixed files.
- **Limits:** 1,024 processes and threads, 4,096 open files, 1.5 GB unpacked, 1 GB sealed
  (compressed), and three minutes to unpack and start.
- **The bot's requests** go to `arena-api`, a part of the loader that runs beside the bot as another user and has no sockets at
  all. It turns each action into the same JSON line that a `bot stdio` program writes, so the loader checks, signs and
  records both kinds alike.

`loader/image.go` is that sandbox as code, and `test-sandbox.sh` tries to get out of it.
