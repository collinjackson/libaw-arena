# Arena rules

- **Seats:** bots take the seats in turn order. In a round-robin every pair plays twice, once
  from each seat.
- **What a bot sees:** its own view of the game (fog applies), and the engine's answers about
  that view.
- **One action at a time.** An illegal action, a fault (out of fuel, a trap, a reply that isn't
  an action) or a module that can't be started ends that bot's turn and counts as a **strike**.
  The game goes on. At most 400 actions a turn; after that the turn is ended for the bot.
- **The end:** one side left standing wins. After day 30 the game is a draw.
- **Luck:** every roll comes from ChaCha8 seeded with the game's seed, as in libaw's server.
  The seed is part of the game record. In a round-robin run by GitHub Actions it comes from the
  [drand](https://drand.love) quicknet round published right after the bots are built: game i's
  seed is the first 8 bytes (big-endian) of sha256(`libaw-arena/RANDOMNESS/i`). The record's
  `beacon` entry names the round, and `arena verify` checks the seed against it; anyone can
  fetch the round from `https://api.drand.sh/52db9ba70e0cc0f6eaf7803dd07447a1f5477735fd3f661792ba94600c84e971/public/ROUND`
  and check the randomness. Battle Lab's League has other dice and a secret of ours in the seed:
  [The dice](observations.md#the-referee-record-libaw-arena-referee-record-v1). The workflow log shows the round drawn, and standings.json repeats it.
- **Standings:** 2 points a win, 1 a draw.
- **Rated seasons** have their own rules on top of these (machine, time control, day-limit rule,
  rating, and what happens when a game dies): [seasons.md](seasons.md).
- **Pipe Seams** can be attacked, as on AWBW, in a game whose start says so (`seams`): 99 HP, the damage a Neotank would take
  from that unit with no luck, and passable rubble once broken. In any other game they are walls, and an attack on one is illegal.
  A bot that never attacks seams can play either kind.
  Battle Lab's League allows them from its game 101 on (record number 7000001010; [seasons/league.json](../seasons/league.json)).
  A container image sealed on the second or third loader, or a WebAssembly module sealed before the fourth, is never offered these attacks,
  though its opponent may make them ([sealed/README.md](../sealed/README.md)).

## Game records

`arena play` and `arena round-robin` write each game as JSON (format `libaw-arena-game`,
version 1): the seed, the rules, each bot's name and the sha256 of its module, the starting
state, every action with the fuel it took, strikes, the result and a hash of the final state.

`arena verify GAME.json` replays a record from its start, seed and actions alone, with no bots,
and checks the result and the final state. Anyone can check any game this way.

## Modes

Every event plays each pair in every mode in [`modes.json`](../modes.json): Standard (the map as
it is), High Funds (AWBW's rules: no starting funds, 2,000 a turn per income property instead of 1,000) and Fog (each bot sees only what its
units and buildings see; the referee and the records see everything, and the replays are
published only after the event). The leaderboard shows each bot's win rate per mode. A mode
is `{"name", "title"}` plus any of `fog` (bool), `starting_funds` and `funds_per_property`.
Game i of the k-th mode is seeded as game i + 1000k, so no two modes share dice.
