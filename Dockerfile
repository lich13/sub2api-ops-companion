ARG NODE_IMAGE=node:lts-bookworm-slim
ARG RUST_IMAGE=rust:bookworm
ARG RUNTIME_IMAGE=debian:bookworm-slim@sha256:7ff6ba31527b9e336162fa061746c366c4b2032f4d2cff2078bea43f78efe3f8
FROM ${NODE_IMAGE} AS frontend
WORKDIR /build
RUN npm install --global pnpm@latest
COPY frontend/package.json frontend/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
COPY frontend/ ./
RUN pnpm build

FROM ${RUST_IMAGE} AS backend
WORKDIR /build
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY xtask/Cargo.toml ./xtask/Cargo.toml
RUN mkdir -p src xtask/src \
    && printf '' > src/lib.rs \
    && printf 'fn main() {}\n' > src/main.rs \
    && printf 'fn main() {}\n' > xtask/src/main.rs \
    && cargo build --release --locked --bin settlement \
    && cargo clean --release --locked -p settlement -p settlement-tools \
    && rm -rf src
COPY src ./src
RUN touch src/lib.rs src/main.rs \
    && cargo build --release --locked --bin settlement

FROM ${RUNTIME_IMAGE}
RUN useradd -u 10002 -M settlement
ARG APP_REVISION=development
ENV PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
ENV DATA_DIR=/data APP_REVISION=${APP_REVISION} SETTLEMENT_ASSETS=/app/frontend/dist
LABEL org.opencontainers.image.title="Sub2API Settlement" org.opencontainers.image.version="0.17.0" org.opencontainers.image.revision=${APP_REVISION}
WORKDIR /app
COPY --from=backend /build/target/release/settlement ./settlement
COPY --from=frontend /build/dist ./frontend/dist
USER 10002:10002
EXPOSE 18082
STOPSIGNAL SIGTERM
CMD ["/app/settlement"]
