# A static binary in an empty image. The model is downloaded on first start into /data (mount a volume to keep
# it), or give a local model directory with --model.
#   podman build -t ha-intent-matcher .
#   podman run -v ./examples/sentences/sv:/sentences:ro -v hims-data:/data -p 10500:10500 ha-intent-matcher \
#     --sentences /sentences --wyoming tcp://0.0.0.0:10500
FROM docker.io/library/rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock openapi.json ./
COPY src src
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    cargo build --release --locked && cp target/release/ha-intent-matcher /ha-intent-matcher

FROM scratch
COPY --from=build /ha-intent-matcher /ha-intent-matcher
EXPOSE 8090 10500
# Listens on all interfaces inside the container; pass --host 127.0.0.1 last to override with host networking.
ENTRYPOINT ["/ha-intent-matcher", "--host", "0.0.0.0", "--cache-dir", "/data/cache"]
