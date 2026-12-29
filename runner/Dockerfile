# bot-runner's image. Context: this repo's root (runner/deploy.sh). The build runs every test locked down as it is
# in production: Linux, root at the start, no BOT_RUNNER_DEV.
FROM rust:1.99.1-slim-bookworm AS build
RUN rustup target add wasm32-unknown-unknown && apt-get update && apt-get install -y --no-install-recommends git ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN mkdir /empty && chmod 555 /empty
RUN ./runner/examples.sh
RUN cd runner && cargo build --release --locked && LOCKED=1 cargo test --release --locked -- --test-threads 1 --nocapture
RUN cp runner/target/release/bot-runner /bot-runner && /bot-runner probe 20001 > /probe.json && cat /probe.json && ! grep -q WORKED /probe.json && grep -q '"locked":true' /probe.json

# Nothing but the program and what it links to: no shell, no tools.
FROM gcr.io/distroless/cc-debian12
COPY --from=build /bot-runner /bot-runner
COPY --from=build /empty /empty
ENTRYPOINT ["/bot-runner"]
