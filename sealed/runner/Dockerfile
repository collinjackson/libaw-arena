# The programs `sealed/author` packs a bot in, built the same way every time: sealed/build-runner.sh.
FROM rust:1.99-alpine@sha256:44819b27be4c97b0e4d7203bd2e02c4820f97700211b6a37fb4c246a2de59383 AS build
ENV RUSTUP_TOOLCHAIN=1.99.1 SOURCE_DATE_EPOCH=0 CARGO_INCREMENTAL=0 RUSTFLAGS="--remap-path-prefix=/usr/local/cargo=/cargo"
# A static CPython (PSF license).
ADD --checksum=sha256:de3338b7a99a10877f6c7c79a28530081b1ebc69c9df89e425443b588ed2ccab https://github.com/astral-sh/python-build-standalone/releases/download/20261215/cpython-3.13.18%2B20261215-x86_64-unknown-linux-musl-noopt%2Bstatic-full.tar.zst /python.tar.zst
RUN apk add --no-cache zstd && mkdir /py && zstd -dc --long=31 /python.tar.zst | tar x -C /py && rm /python.tar.zst
COPY . /src
WORKDIR /src/sealed/runner
RUN PYTHON_DIST=/py/python cargo build --release --locked --features python
# The license of everything that is now inside them.
RUN cargo metadata --offline --locked --format-version 1 --features python --filter-platform x86_64-unknown-linux-musl > /meta.json \
 && /py/python/install/bin/python3.13 -I notices.py /py/python /meta.json licenses/musl-COPYRIGHT "$(rustc --print sysroot)/share/doc" > /THIRD_PARTY_NOTICES
FROM scratch
COPY --from=build /src/sealed/runner/target/release/runner /src/sealed/runner/target/release/python-runner /src/sealed/runner/target/release/opponent /THIRD_PARTY_NOTICES /
