# A static binary in an empty image. The model is downloaded on first start into /data (mount a volume to keep
# it), or give a local model directory with --model. The target with-model has multilingual-e5-small in the image
# (about 0.5 GB more), so it starts without internet access.
#   podman build -t ha-intent-matcher .                                   (or --target with-model)
#   podman run -v ./examples/sentences/sv:/sentences:ro -v hims-data:/data -p 10500:10500 ha-intent-matcher \
#     --sentences /sentences --wyoming tcp://0.0.0.0:10500
FROM docker.io/library/rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock openapi.json ./
COPY src src
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    cargo build --release --locked && cp target/release/ha-intent-matcher /ha-intent-matcher
RUN mkdir -p /out/data/cache

FROM build AS model
RUN /ha-intent-matcher --download --cache-dir /out/model

FROM scratch AS slim
COPY --from=build /ha-intent-matcher /ha-intent-matcher
# Runs as an unprivileged user. A new volume on /data takes this ownership; an older one needs a chown (CHANGELOG).
COPY --from=build --chown=65532:65532 /out/data /data
USER 65532:65532
EXPOSE 8090 10500
# Defaults as environment variables, so that options given as HIM_* (or on the command line) override them.
# The HTTP API listens on all interfaces inside the container; set HIM_HOST=127.0.0.1 with host networking.
ENV HIM_HOST=0.0.0.0 HIM_CACHE_DIR=/data/cache
# The first start downloads the model (about 0.5 GB), hence the long start period. The check reads HIM_HOST and
# HIM_PORT, so set the port that way rather than with --port.
HEALTHCHECK --interval=30s --timeout=10s --start-period=10m CMD ["/ha-intent-matcher", "--healthcheck"]
ENTRYPOINT ["/ha-intent-matcher"]

# The model in the image, read-only in /models (the binary looks there before the cache).
FROM slim AS with-model
COPY --from=model /out/model/models /models
HEALTHCHECK --interval=30s --timeout=10s --start-period=2m CMD ["/ha-intent-matcher", "--healthcheck"]

# The Home Assistant OS app (ha-app/, docs/ha-app.md): the image with the model, run by Supervisor. It runs as root
# because Supervisor writes /data and its options.json (mode 0600) as root. Wyoming on all interfaces of
# Supervisor's internal network; the HTTP API stays on loopback, where the health check reaches it.
FROM with-model AS app
USER 0:0
ENV HIM_HOST=127.0.0.1 HIM_WYOMING=tcp://0.0.0.0:10500

# The default target is the image without the model.
FROM slim
