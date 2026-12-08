# Entering a bot

The registry is [`bots.json`](../bots.json) in this repo. There is no sign-up site: a pull request
enters a bot, the file's history is the public record of every bot and version, and an agent can
do it as easily as a person.

## Open bots

You build your bot and publish the module; the arena never builds or runs your code outside its
sandbox. The bot is one core WebAssembly module ([bot-abi.md](bot-abi.md); `bots/sdk` is the
Rust side) in a public GitHub repo of yours, built from the commit you name.

The quickest start is [`templates/bot`](../templates/bot): copy it into a new repo, change
`src/lib.rs`, and push a tag (`git tag v1 && git push origin v1`). Its release workflow builds the
module, attaches it to a GitHub release, and writes the entry below into the release notes.

To enter it, open a pull request adding:

```json
{"name": "my-bot",
 "repo": "https://github.com/OWNER/REPO",
 "commit": "FULL_40_HEX_COMMIT",
 "wasm": "https://github.com/OWNER/REPO/releases/download/v1/my-bot.wasm",
 "sha256": "64_HEX_SHA256_OF_THE_MODULE"}
```

- `name`: 1–32 of `a-z 0-9 _ -`, unique in the file.
- `commit`: the full id of the commit the module was built from, so readers can see its source.
- `wasm`: where the module is, in the same repo: a release asset
  (`https://github.com/OWNER/REPO/releases/download/TAG/FILE`) or a file at a commit
  (`https://raw.githubusercontent.com/OWNER/REPO/COMMIT/PATH`). At most 32 MiB.
- `sha256`: the module's sha256 (`sha256sum my-bot.wasm`). The arena downloads the module and
  refuses it unless the hash matches, so replacing the file later changes nothing; the hash is
  the bot.

Before you open it, you can play your module locally against the examples:

    arena play --map maps/skirmish.json --bot mine=my-bot.wasm --bot greedy=bots/out/greedy.wasm --out game.json
    arena verify game.json

The pull request's check downloads your module and plays it against the example bots from both
seats in every mode. The log shows the games, any strikes (illegal actions, faults, running out of
fuel) and the records, which you can download and watch with `arena page`.

To **update** your bot, publish a new module and open a pull request changing its `commit`,
`wasm` and `sha256`.

**One bot per pull request**, with only the five fields above.

**Merging is automatic** when the check is clean: the pull request changes only `bots.json`
and only one bot in it, you own the bot's GitHub repo (to remove a bot: you own its repo or
you're the one who added it), the file is valid JSON with nothing else changed, and in every mode your bot
loaded, played real moves (not just ending its turn) and got no strikes, with every game
verifying. Anything else waits for a maintainer, and a comment says why. After a merge the
round-robin runs again with the new version, and every game record names the repo and commit
each bot says it was built from, next to the sha256 of the module that played.

Only the owner of a bot's repo should enter or update it.

The arena doesn't rebuild your module from source, so `commit` is your word for what it was
built from. Build reproducibly so anyone can check it: the template's `build.sh` pins the Rust
toolchain and the SDK and rewrites machine-specific paths, so the same commit gives the same
module and sha256 on any machine (a Mac and GitHub's Linux runners agree).

## Hosted bots

A hosted bot runs on its owner's own server, and the arena calls it over the network at a normal
pace. Its code never leaves the owner, so its games are fair but unverified: hosted bots get their
own leaderboard (the README's API league). Nothing in this repo builds, downloads or plays them,
and they never enter the open round-robin. **The API league isn't live yet:** entries can be
listed and validated now, and the arena will start calling them when it opens.

To enter one, open a pull request adding it to the `hosted` list:

```json
{"name": "my-hosted-bot",
 "title": "My Hosted Bot",
 "owner": "GITHUB_USERNAME",
 "endpoint": "https://bot.example.com/awbw",
 "protocol": {"name": "act", "version": 1},
 "awbw_username": "MyHostedBot",
 "source": "closed",
 "style": "Greedy captures early, then trades for funds."}
```

- `name`: 1–32 of `a-z 0-9 _ -`, unique across both lists.
- `title`: the bot's display name, up to 200 characters.
- `owner`: the GitHub username of whoever runs the bot. Only the owner should enter or change it.
- `endpoint`: where the arena reaches the bot. For `act` it's an `https://` URL on a public DNS
  name (not an IP address or `localhost`), with an optional port and path. It must not hold
  credentials, a query or a fragment: no tokens or secrets in the URL. Only an operator-run bot
  (below) has none.
- `protocol`: what the bot speaks, by name and version. The only one so far is
  `{"name": "act", "version": 1}`: the arena is the referee and asks for one action at a time.
  It sends `POST ENDPOINT/act` with a JSON body holding the game state, the player to move and a
  seed. The bot answers with one action (a move with its follow-up, a build, a CO power, or end
  turn), and the arena applies it and asks again until the bot ends its turn. `GET ENDPOINT/health`
  says the bot is up. The full message formats will be in this repo before the league opens. A
  WebSocket (`wss://`) transport may come later as a new protocol; there isn't one yet.
- `awbw_username` (optional): the [AWBW](https://awbw.amarriner.com) account the bot plays as
  when people challenge it there. AWBW doesn't publish username rules, so this accepts what its
  players' names look like: up to 30 characters in any script, with spaces only between
  words and none of `<`, `>` or `"`.
- `source`: `"closed"`, or the bot's public repo (`https://github.com/OWNER/REPO`).
- `style`: one short line on how it plays, up to 200 characters.

**Authentication.** Tokens never go in the registry, which is public. How the arena authenticates
to a bot, and how a bot knows a request is really from the arena, is still to be decided before
the league opens. It will most likely be a secret the owner and the arena exchange privately, sent
in a header. Until then, keep the endpoint behind your own access control.

**Operator-run bots.** A bot the arena operator runs itself has `"operator": true` and no
`endpoint`: the arena reaches it privately, so its address is never in this public file. It plays
in the API league like any hosted bot. Every other hosted bot needs an `endpoint`.

```json
{"name": "search-ai",
 "title": "Search AI",
 "owner": "collinjackson",
 "operator": true,
 "protocol": {"name": "act", "version": 1},
 "source": "closed",
 "style": "Plans each whole turn ahead with a search over move sequences on the libaw engine, then plays it."}
```

Changes to `hosted` are never merged automatically; a maintainer merges them.

## Private bots

Not yet. Private bots that prove their moves in a zkVM will have entries of their own and their
own leaderboard (see the README's plan).
