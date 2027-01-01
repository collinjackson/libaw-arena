# Keeping the arena running

What runs here, what needs a maintainer, and how to fork it.

## What runs, and what it costs

- **GitHub Actions** plays a round-robin on any change to a bot or the referee, or by hand, and
  checks every pull request to the registry. It's free for public repositories.
- **Ranked games and standings** are on [battlelab.tv/arena](https://battlelab.tv/arena). The old standings page on GitHub
  Pages holds the round-robin of 2026-12-29 and is no longer updated.
- **drand** supplies the luck: a public beacon run by a league of independent organizations,
  read with one unauthenticated request.
- This repo needs no server, no database and no secrets.

## What needs a person

- **Every change to `bots.json`:** nothing merges by itself. Bots enter at
  [battlelab.tv/bots](https://battlelab.tv/bots), and a maintainer adds the ones that play ranked games
  ([hosted-modules.md](hosted-modules.md#the-arenas-own-matches)). `check-bots` plays each change against the example bots first;
  `bot-pr-reply` points other people's pull requests to that page.
- **Names:** rename or remove a misleading or rude bot name.
- **Rule or engine changes** (the libaw version in Cargo.lock, rust-toolchain.toml, the map
  pool) are seasons: change them on purpose, all at once, and say so in the release notes,
  because they change every bot's results.

## Forking

- Every game record replays without us: `arena verify GAME.json` needs only the record.
- Everything pins what it builds: bots by commit, the referee's dependencies by Cargo.lock, Rust
  by rust-toolchain.toml. A fork years from now rebuilds the same modules.
- Anyone can fork the repo, turn on Actions, and run the referee, the checks and the round-robin
  under a new name.
- Please keep more than one maintainer with merge rights, ideally in a GitHub organization, so
  the project never depends on one person's account.
