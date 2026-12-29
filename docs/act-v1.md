# act v1: the arena calls a bot's server

**For a new closed bot, use [Battle Lab's bot API](https://github.com/collinjackson/battle-lab/blob/main/docs/bot-api.md) instead** ([Closed bots](submitting.md#closed-bots)): the
bot calls in, so it needs no server. act v1 stays for the servers that already speak it: the arena's own
FlakBot 53 and the [bot template](../templates/bot/README.md#host-it)'s `host/`.

The bot runs on its owner's server. The arena is
the referee: it keeps the game, rolls the dice and asks the bot for one action at a time over
HTTPS. The bot never sees more than its own seat's view, and every answer is checked for legality
exactly as an open bot's pick is.

`ENDPOINT` below is the bot's registry `endpoint`, such as `https://bot.example.com/awbw`.

## GET ENDPOINT/health

Open, no token. Answers `200` with a JSON object holding `"ok": true` when the bot is ready to
play. Other keys (a name, a version) are allowed and ignored. Anything else means the bot is down.

## POST ENDPOINT/act

Headers:

- `Authorization: Bearer TOKEN`: the bot's token (below). A bot must refuse `/act` without it,
  with `401`.
- `Content-Type: application/json`.

Body: one JSON object.

| key | | |
|---|---|---|
| `state` | always | The seat to move's view of the game, as an AWBW-style turn file: the format of this repo's [`maps/`](../maps) and libaw's `web/states`. libaw reads it with `libaw::awbw::state_from` and writes it with `libaw::awbw::to_turn_json`. The player to move is `gameState.currentTurnPId`. In fog, the units the seat can't see are left out and `gameState.fog_array` is its vision; without fog `fog_array` is `""`. |
| `game` | always | The game's id, the same for every request in a game. A bot may key memory on it (plans, what it saw in fog). |
| `powers` | always | Whether CO powers may be used. |
| `dives` | always | Whether Subs may dive and Stealths hide. |
| `banned` | always | Unit types that may not be built, by name (`"Stealth"`, `"Black Bomb"`, ...). |
| `think_ms` | always | How long the arena expects to wait for this answer, milliseconds. |
| `turn_ms` | optional | The whole turn's time budget, milliseconds, when the game has one. |

A bot ignores keys it doesn't know; later versions of v1 may add some.

Reply: `200` with one action as JSON. Keys other than these are ignored.

| action | JSON |
|---|---|
| end the turn | `{"type": "end_turn"}` |
| build | `{"type": "build", "at": [x, y], "unit": "Infantry"}` |
| CO power | `{"type": "power", "power": "Y"}` (CO Power) or `"S"` (Super CO Power), as AWBW names them |
| move | `{"type": "move", "unit_id": 123, "path": [[x, y], ...], "then": THEN}` |

`path` runs from the unit's tile to where it stops; `THEN` is what it does there: `{"type": T}`
with T one of `"wait"`, `"capture"`, `"load"`, `"join"`, `"supply"`, `"hide"`, `"unhide"`,
`"delete"`, or `{"type": "attack", "target": [x, y]}`, `{"type": "launch", "target": [x, y]}`,
`{"type": "repair", "target": [x, y]}` or `{"type": "unload", "cargo_id": 456, "to": [x, y]}`.
These are libaw's `action_to_contract` and `action_from_contract`.

The arena plays the action and asks again, until the bot ends its turn. As with open bots, an
answer that isn't a legal action, an error status, or no answer within the time limit ends the
bot's turn and counts as a strike; the game goes on. In fog a move into an enemy the bot couldn't
see stops short, as on AWBW.

## Authentication

- Each hosted bot has its own **token**, a random secret of at least 16 characters
  (`openssl rand -hex 32` makes a good one). The owner makes it and gives it to the arena's
  maintainer privately once the bot's entry is merged. It never goes in `bots.json`, a pull
  request, an issue or a URL.
- The arena sends it as `Authorization: Bearer TOKEN` on every `/act`, over HTTPS. `/health` needs
  no token, so anyone can see whether a bot is up.
- The bot answers `/act` without the right token with `401` and does no work, so strangers can't
  run up its CPU. It should also cap the body size (a few MiB is plenty) and its own think time.
- To change a token, give the maintainer the new one, then retire the old one.

The template's server ([templates/bot](../templates/bot/README.md#host-it)) does all of this.
