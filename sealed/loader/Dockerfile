# The Confidential Space loader image. Build context: made by build-loader.sh, which builds it
# reproducibly: BuildKit, SOURCE_DATE_EPOCH, rewrite-timestamp).
# Both bases are pinned by digest (linux/amd64 manifests), and so is the Go toolchain (go1.25.14 in
# that golang image; GOTOOLCHAIN=local so it never downloads another). The loader is a static Go
# binary, standard library only, built with -trimpath and no build ID. arena-api is a static Rust
# program with crates.io dependencies, pinned by runner/Cargo.lock.
FROM --platform=linux/amd64 golang@sha256:c268a04d59aea0b180ed9946a658cfab9e7b3391dc90eed6e4969ccff98c851f AS build
ENV GOTOOLCHAIN=local CGO_ENABLED=0 GOOS=linux GOARCH=amd64 GOFLAGS=-mod=mod
WORKDIR /src
COPY go.mod ./
COPY transcript/ transcript/
COPY loader/ loader/
RUN go build -trimpath -buildvcs=false -ldflags="-buildid= -s -w" -o /loader ./loader && go version && sha256sum /loader

# The bot API that a bot in a container image talks to (image.go): a static Rust program from this repository.
FROM --platform=linux/amd64 rust:1.99-alpine@sha256:44819b27be4c97b0e4d7203bd2e02c4820f97700211b6a37fb4c246a2de59383 AS api
ENV RUSTUP_TOOLCHAIN=1.99.1 CARGO_INCREMENTAL=0 RUSTFLAGS="--remap-path-prefix=/usr/local/cargo=/cargo"
COPY api/ /src/
WORKDIR /src/sealed/runner
RUN cargo build --release --locked --no-default-features --bin arena-api && cp target/release/arena-api /arena-api && sha256sum /arena-api

# The runtime base: distroless cc-debian12 (glibc, root), since the bot is an ordinary glibc binary.
FROM --platform=linux/amd64 gcr.io/distroless/cc-debian12@sha256:6dc8478fd8e790ae427aeff51e588573dec83b13adb7e5d10505a717927009b5 AS base

# The bot's sandbox root (sandbox.go): a copy of the runtime base with nothing writable and no
# home, run or tmp, plus the loader itself (public) as the sandbox's first stage.
FROM build AS sandbox
COPY --from=base / /sbx/
RUN rm -rf /sbx/tmp /sbx/var/tmp /sbx/run /sbx/home /sbx/root /sbx/var/lib/dpkg /sbx/usr/share/doc \
 && cp /loader /sbx/loader \
 && chown -R 0:0 /sbx && chmod -R a-w /sbx

FROM base
COPY --from=sandbox /sbx /sandbox
COPY --from=build /loader /loader
COPY --from=api /arena-api /arena-api
# Confidential Space launch policy: the operator may set only these variables, may not change the
# command, and the container's own log goes to Cloud Logging (the loader logs its steps and the
# attestation claims; never the bot's output). Owners' key-release conditions pin BUNDLE, KMS_KEY
# and WIP (docs/sealed-bots.md, step 3).
LABEL "tee.launch_policy.allow_env_override"="BUNDLE,KMS_KEY,WIP,REFEREE_IP,GAME_ID,SEAT"
LABEL "tee.launch_policy.log_redirect"="always"
ARG VARIANT=release
LABEL "sealed.variant"="${VARIANT}"
# Confidential Space opens only EXPOSEd ports in the VM's own firewall.
EXPOSE 8080/tcp
ENTRYPOINT ["/loader"]
