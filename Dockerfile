FROM rust:1-bookworm AS builder

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates pkg-config libssl-dev python3 \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY apps ./apps
COPY scripts/stage_model.py ./scripts/stage_model.py

RUN mkdir -p /out \
    && python3 scripts/stage_model.py /out/models/multilingual-e5-small-int8 \
    && cargo build --release --locked -p codeatlas \
    && cp target/release/codeatlas /out/codeatlas

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates git libssl3 \
    && rm -rf /var/lib/apt/lists/*

COPY --from=builder /out/codeatlas /usr/local/bin/codeatlas
COPY --from=builder /out/models/multilingual-e5-small-int8 /usr/lib/CodeAtlas/models/multilingual-e5-small-int8
COPY LICENSE NOTICE THIRD_PARTY_NOTICES.md /usr/share/doc/codeatlas/

ENV CODEATLAS_MODEL_DIR=/usr/lib/CodeAtlas/models/multilingual-e5-small-int8
WORKDIR /workspace

ENTRYPOINT ["codeatlas", "serve"]
