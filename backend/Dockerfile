FROM rust:1.100.1-bookworm@sha256:49b7b30d7c9511319995d1d5f6ad7a1859588064d6d8cb67dac487c548d71d86 AS chef
WORKDIR /build
RUN cargo install cargo-chef --version 0.1.78 --locked

FROM chef AS planner
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /build/recipe.json ./
RUN cargo chef cook --locked --release --bin pigeonhole --recipe-path recipe.json
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
COPY schema/ schema/
RUN cargo build --locked --release --bin pigeonhole && strip --strip-unneeded target/release/pigeonhole

FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
WORKDIR /app
COPY --from=builder /build/target/release/pigeonhole /app/pigeonhole
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["/app/pigeonhole"]
