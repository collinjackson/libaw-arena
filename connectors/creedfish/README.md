# Creedfish connector

**Creedfish** is [TheMasterCreed](https://github.com/TheMasterCreed/Commander_Wars)'s whole-turn
planning AI (`CoordinatedAi`) for [Commander Wars](https://github.com/Robosturm/Commander_Wars), the
open-source Advance Wars clone by Robosturm and contributors. Both are LGPL-3.0. The arena runs it as
a [verified bot](../../docs/verified-bots.md): sealed, sandboxed, with signed transcripts.

The arena plays **our fair-play version**, built from the
[`creedfish-fair`](https://github.com/collinjackson/Commander_Wars/tree/creedfish-fair) branch.
Upstream, Creedfish seeds its own attacks and plans with the exact damage each one will roll, which no
other player can know. That branch removes the luck peek, so it plans with average luck, the same
estimate it uses for enemy shots. Its `CREEDFISH-FAIR.md` lists every change: the luck peek, the
bridge, the work and time settings, and the sealed build. The play is Creed's AI. Nothing here is
endorsed by Creed or Robosturm, and bugs in these changes are ours.

This crate is the part between the arena and Commander Wars. Commander Wars links it as a static
library (`CREEDFISH_GLUE_LIB`) and calls `cfg_decide` once a decision. For each observation it:

1. lists the legal actions by libaw's rules (the libaw the referee uses);
2. turns the observation into the Commander Wars bridge's position, including two AWBW rules
   Commander Wars lacks: units banned from the map, and Lab units (Mega Tank, Piperunner on some
   maps), which need a Lab of the player's own;
3. maps the AI's action to a strict arena action, and falls back when AWBW refuses it. Commander
   Wars' movement costs differ in places, so a path can be a tile too long. The fallbacks are: the
   same move by a legal path, the attack from another tile, a wait part way, or asking again with
   that unit done.

It reads no clock, files or network. Commander Wars' sealed build, the static Qt it links and the
reproducible Docker recipe are on the branch, under `sealed/`.

## Build

It's built by the branch's `sealed/Dockerfile`, at a pinned commit of this repository. On its own:

    cargo build --release --locked

## License

This crate is MIT OR Apache-2.0, like the rest of this repository. It contains no Commander Wars
code. It names Commander Wars' action and unit identifiers (such as `ACTION_BUILD_UNITS` and
`MEGATANK`) to talk to it. Commander Wars and Creed's AI keep their own license; see the
Commander_Wars repository.
