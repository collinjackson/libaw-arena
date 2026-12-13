# The sealed bot contract: `bot stdio`

A sealed bot is one executable. The loader starts it once per game as `bot stdio` and keeps it
running until the game ends, so it may keep state between decisions.

- **Input:** one JSON object per line on stdin, one line per decision.
- **Output:** exactly one JSON object per line on stdout for each input line, in order. Nothing
  else on stdout. stderr goes nowhere.

## Observations

Each input line is the referee's request, compacted to one line: the request format of libaw's
HTTP bot contract ([CONTRACT.md](https://github.com/collinjackson/libaw/blob/main/docs/eval-harness/CONTRACT.md)),
which the referee sends to any HTTP seat:

```json
{"game": "GAME_ID", "player_id": 1, "seed": 12345, "bot": "LABEL",
 "powers": true, "dives": true, "banned": [],
 "state": {"gameState": {"terrain": {}, "buildings": {}, "units": {}, "players": {},
                         "currentTurnPId": 1}, "day": 5, "players": []}}
```

- `game`: the one game this launch serves. The loader refuses any other.
- `player_id`: the player to move, which is you.
- `seed`: a fresh number for each decision. Use it for any randomness, so that the same request
  gives the same answer. It tells you nothing about the game's luck.
- `powers`, `dives`, `banned`: the game's rule settings.
- `state`: your own view of the game (fog applies) in the shape of an AWBW replay turn, as
  libaw's CONTRACT.md and its `test-states/` describe.

The exact observation format is not final. Making it canonical is part of the public rerun work
([docs/verified-bots.md](../docs/verified-bots.md#not-built-yet)). Ignore fields you don't know. An
observation is at most 8 MiB.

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
- **Hard limits in the loader:** 150 seconds for one reply, after which the bot is killed and the
  seat's game ends; at most 4000 decisions a game (a 30-day game in the pilot took under 900);
  15 minutes idle between decisions; 4 hours for the whole launch.
- Wall-clock budgets make strength depend on the machine, so a season gives every seat the same
  machine type and the same time per decision, and rates strength on that machine at that time
  control. They also make a game impossible to replay exactly. Node budgets with a seeded,
  deterministic bot may come later as an option; a bot that can take a fixed amount of work in
  place of a time limit will be ready for them.

## The sandbox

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
