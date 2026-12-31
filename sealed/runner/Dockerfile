# The programs `sealed/author` uses, built the same way every time: sealed/build-runner.sh.
FROM rust:1.99-alpine@sha256:44819b27be4c97b0e4d7203bd2e02c4820f97700211b6a37fb4c246a2de59383 AS build
ENV RUSTUP_TOOLCHAIN=1.99.1 SOURCE_DATE_EPOCH=0 CARGO_INCREMENTAL=0 RUSTFLAGS="--remap-path-prefix=/usr/local/cargo=/cargo"
RUN apk add --no-cache python3
COPY . /src
WORKDIR /src/sealed/runner
RUN cargo build --release --locked --bin runner --bin opponent
# The license of everything that is now inside them.
RUN cargo metadata --offline --locked --format-version 1 --filter-platform x86_64-unknown-linux-musl > /meta.json \
 && python3 -I notices.py /meta.json licenses/musl-COPYRIGHT "$(rustc --print sysroot)/share/doc" > /THIRD_PARTY_NOTICES
FROM scratch
COPY --from=build /src/sealed/runner/target/release/runner /src/sealed/runner/target/release/opponent /THIRD_PARTY_NOTICES /
