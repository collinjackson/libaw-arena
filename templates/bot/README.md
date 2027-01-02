# A Battle Lab bot

A starting point for a [Battle Lab](https://battlelab.tv/bots/guide) bot in Rust. One source,
`src/lib.rs`, runs either way:

- **open** (how a public bot is entered): Battle Lab downloads your WebAssembly module and plays it in its sandbox;
- **hosted**: you run the same module on your own server with `host/`, which speaks
  [act v1](https://github.com/collinjackson/libaw-arena/blob/main/docs/act-v1.md).

To keep your source to yourself, connect to [Battle Lab's bot API](https://github.com/collinjackson/battle-lab/blob/main/docs/bot-api.md) instead: it needs no server.

Copy this folder into a new repo of yours, then:

    ./build.sh

`build.sh` builds it reproducibly: the same commit gives the same module and sha256 on any
machine, so anyone can check that a registered module came from its commit. `src/lib.rs` is
the bot; [bot-abi.md](https://github.com/collinjackson/libaw-arena/blob/main/docs/bot-abi.md)
says what it gets and what it answers. The SDK and the sandbox are in
[libaw-arena](https://github.com/collinjackson/libaw-arena), and the rules engine is
[libaw](https://github.com/collinjackson/libaw).

The folder comes with this project's own licenses, MIT or Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`). Keep them for your bot, or
put another license in one `LICENSE` file. Battle Lab needs a license file in the repo to take a release.

## Enter it as an open bot

Make the repo public and push to `main`: whenever the module changes, `.github/workflows/release.yml`
attaches it to a new release and puts its `bots.json` entry in the notes. To name a release yourself,
push a tag (`git tag v1 && git push origin v1`). Submit the release at [battlelab.tv/bots](https://battlelab.tv/bots), under "On Battle
Lab": it's checked, then plays playtests there, and rated games if you turn them on
([hosted-modules.md](https://github.com/collinjackson/libaw-arena/blob/main/docs/hosted-modules.md)). GitHub also signs which
commit the module came from, which ranked games need.

## Host it

`host/` is a small server, `bot-host`, that loads the module `build.sh` made into the arena's own
sandbox (the referee's host for `libaw.ask`, with the same fuel and memory limits) and answers
act v1: `GET /health` for anyone, `POST /act` only with your token. The repo may stay private.

**Run it locally.** Make a token, build, serve, and check it end to end. `play` asks `/health`,
makes sure `/act` without the token is refused, then plays a whole game through HTTP against one
of the arena's example bots and fails if any reply wasn't a legal action:

    export BOT_TOKEN=$(openssl rand -hex 32)       # keep it secret
    ./build.sh
    (cd host && cargo run --release) &             # serves on :8080
    # an opponent and a map from the arena's repo, cloned next to this one:
    #   git clone https://github.com/collinjackson/libaw-arena ../libaw-arena
    #   (cd ../libaw-arena/bots/greedy && cargo build --release --target wasm32-unknown-unknown)
    (cd host && cargo run --release -- play http://127.0.0.1:8080 \
        --map ../../libaw-arena/maps/skirmish.json \
        --against ../../libaw-arena/bots/greedy/target/wasm32-unknown-unknown/release/greedy.wasm)

`cd host && cargo test` runs its tests (auth, size limits, a whole game over HTTP).

**Deploy it** on any host that runs a container and gives it an HTTPS address. The `Dockerfile`
builds the module and the server into one small image; put `BOT_TOKEN` in the host's secret
store, never in the image. The arena asks for one action at a time, so one CPU and 512 MiB are
plenty, and the server keeps no state between requests (any number of instances works). On
Google Cloud Run, for example:

    gcloud artifacts repositories create bots --repository-format docker --location us-central1
    gcloud builds submit --tag us-central1-docker.pkg.dev/PROJECT/bots/my-bot
    printf %s "$BOT_TOKEN" | gcloud secrets create my-bot-token --data-file -
    gcloud secrets add-iam-policy-binding my-bot-token --role roles/secretmanager.secretAccessor \
        --member serviceAccount:PROJECT_NUMBER-compute@developer.gserviceaccount.com
    gcloud run deploy my-bot --image us-central1-docker.pkg.dev/PROJECT/bots/my-bot \
        --region us-central1 --allow-unauthenticated --set-secrets BOT_TOKEN=my-bot-token:latest \
        --min-instances 0 --max-instances 2 --cpu 1 --memory 512Mi --concurrency 4
    # then check the deployed bot the same way:
    (cd host && cargo run --release -- play https://my-bot-....run.app --map ... --against ...)

`--allow-unauthenticated` lets the arena reach it; the token keeps everyone else out. With
`--min-instances 0` it costs nothing while idle.
