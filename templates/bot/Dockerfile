# The bot as a hosted bot: build.sh's module served by host/ (act v1 over HTTP, bearer token).
#   docker build -t my-bot .
#   docker run -p 8080:8080 -e BOT_TOKEN=$(openssl rand -hex 32) my-bot
# Any container host runs it; README.md "Host it" deploys it on Cloud Run.
FROM rust:1-bookworm AS build
WORKDIR /bot
COPY . .
RUN ./build.sh && cp target/wasm32-unknown-unknown/release/*.wasm /bot.wasm
RUN cd host && cargo build --release --locked && cp target/release/bot-host /bot-host

FROM debian:bookworm-slim
COPY --from=build /bot.wasm /app/bot.wasm
COPY --from=build /bot-host /app/bot-host
ENV BOT_WASM=/app/bot.wasm PORT=8080
USER nobody
EXPOSE 8080
CMD ["/app/bot-host", "serve"]
