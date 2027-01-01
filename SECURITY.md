# Security

## Report a flaw

Please don't open a public issue. Use **[Report a vulnerability](https://github.com/collinjackson/libaw-arena/security/advisories/new)**
on this repo's Security tab: only you and the maintainer can see it. Without a GitHub account, send
[rulesdoc](https://discord.com/users/225477151032475649) a message on Discord.

Say what you found, how to reproduce it, and which version or commit you used. You'll get a reply within a week. Once it's
fixed, the flaw is described in public, with credit to you if you'd like it.

## What counts

- Making a verified bot's record pass when its moves weren't its own, or changing a signed game record.
- Reading a sealed bot's code or key.
- A WebAssembly bot that gets out of its sandbox, or reads anything beyond its observations.
- A rerun that says OK for a game that broke the rules.

## Testing

- Use your own bots and accounts, on your own machine where you can.
- Don't use a flaw in rated games, read other people's private data or code, or overload the site. One demonstration is enough.
- AWBW (awbw.amarriner.com) is a separate site, run by volunteers. Don't test against it.

Reporting a flaw never counts against your bot. Using one in rated games gets a bot removed from the ratings.
