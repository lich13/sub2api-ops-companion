# syntax=docker/dockerfile:1@sha256:4edf897a3ffa55b89f906fc8cc78afdb3f1834cc9c7083565e611a8a7d5fe99e
FROM node:lts-bookworm-slim@sha256:91800df00693b328158b9ed5ed77eb28d63afdba500fed37789eed57dc17e214 AS settlement-web
WORKDIR /build
RUN npm install --global pnpm@latest
COPY server/settlement/frontend/package.json server/settlement/frontend/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
COPY server/settlement/frontend/ ./
RUN pnpm build

FROM rust:slim-bookworm@sha256:e7e97f5b70b6b2ddad4aa07a235d2cf56863618ea254483aebf9e93fbac6f3bc AS build
WORKDIR /build/server
COPY server/Cargo.toml server/Cargo.lock ./
COPY server/build.rs ./
COPY server/protocol ./protocol
COPY server/vendor ./vendor
# Cargo reads every workspace member's manifest and targets; only the server is built.
COPY server/settlement/Cargo.toml ./settlement/Cargo.toml
COPY server/settlement/src ./settlement/src
COPY server/settlement/xtask ./settlement/xtask
COPY server/src ./src
COPY server/resources ./resources
ARG BUILD_REVISION=development
ENV SUB2OPS_BUILD_REVISION=$BUILD_REVISION
ENV RUSTFLAGS="--remap-path-prefix=/build=/src --remap-path-prefix=/usr/local/cargo=/cargo"
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/build/server/target \
    cargo build --release --locked \
    && install -m 0755 target/release/sub2ops-server /usr/local/bin/sub2ops-server

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && apt-get clean \
    && find /var/lib/apt/lists -mindepth 1 -delete \
    && groupadd --gid 10001 companion \
    && useradd --system --uid 10001 --gid 10001 companion \
    && install -d -o 10001 -g 10001 -m 0700 /data
COPY --from=build /usr/local/bin/sub2ops-server /usr/local/bin/sub2ops-server
COPY --from=settlement-web /build/dist /usr/local/share/sub2ops/settlement
COPY server/resources/modeltrace/LICENSE.txt /usr/share/doc/sub2ops/ModelTrace-LICENSE
COPY server/resources/lm-detector/LICENSE.txt /usr/share/doc/sub2ops/LM-Detector-LICENSE
ARG BUILD_REVISION=development
LABEL org.opencontainers.image.title="Sub2Ops Companion" \
      org.opencontainers.image.revision=$BUILD_REVISION \
      org.opencontainers.image.version="0.1.115"
ENV APP_PORT=18081
ENV SETTLEMENT_ASSETS=/usr/local/share/sub2ops/settlement
ENV MALLOC_ARENA_MAX=2
USER 10001:10001
EXPOSE 18081
ENTRYPOINT ["/usr/local/bin/sub2ops-server"]
CMD ["serve"]
