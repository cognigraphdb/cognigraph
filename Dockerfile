# Console assets are served by the Rust binary at the same origin.
# Base images are pinned by digest; scripts/check-base-images.ts reports a
# pin that has fallen behind its tag.
FROM oven/bun:latest@sha256:3aa040e5445efa09d75bb428a64ba50db13e2b3ac9b6b0c7f145615f62b2ee18 AS console
WORKDIR /ui
COPY ui/package.json ui/bun.lock ./
RUN bun install --frozen-lockfile
COPY ui/index.html ui/build.ts ./
COPY ui/src/ src/
RUN bun run build

# Build stage. Alpine's Rust targets musl and links both binaries statically,
# so the runtime image needs no C library.
FROM rust:1-alpine@sha256:18f976945a72e7862f00f6aa3b3c96e4abb0db4316dbb098498b0eb1b936c915 AS builder
WORKDIR /app
# build-base: mlua vendors LuaJIT and the server's allocator is C (cc + make).
RUN apk add --no-cache build-base
# LuaJIT calls __clear_cache, which lives in libgcc. A static musl link does
# not pull libgcc in by itself, and without it the arm64 link fails.
ENV RUSTFLAGS="-C link-arg=-lgcc"
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
# Both editions are compiled here, before the edition is chosen, so the two
# image builds share this layer and the dependency tree is compiled once.
RUN cargo build --locked --release --no-default-features -p cognigraph-server -p cognigraph-cli \
    && mkdir -p /editions/community \
    && cp target/release/cognigraph-server target/release/cognigraph /editions/community/ \
    && cargo build --locked --release --no-default-features --features enterprise -p cognigraph-server -p cognigraph-cli \
    && mkdir -p /editions/enterprise \
    && cp target/release/cognigraph-server target/release/cognigraph /editions/enterprise/
# The runtime has no loader and no libraries: a binary that needs either
# must fail this build, not the first container that starts it.
RUN for binary in /editions/*/cognigraph-server /editions/*/cognigraph; do \
      if readelf -lW "$binary" | grep -q 'INTERP' || readelf -dW "$binary" | grep -q 'NEEDED'; then \
        echo "$binary is not a static binary" >&2; exit 1; \
      fi; \
    done
# The runtime has no shell, so its filesystem is assembled here: the chosen
# edition's binaries, the Railway start path kept as an alias of the server,
# and a /data mount point owned by the runtime user.
ARG COGNIGRAPH_EDITION=community
RUN case "$COGNIGRAPH_EDITION" in \
      community|enterprise) ;; \
      *) echo "COGNIGRAPH_EDITION must be community or enterprise" >&2; exit 1 ;; \
    esac \
    && mkdir -p /out/bin /out/data \
    && cp "/editions/$COGNIGRAPH_EDITION/cognigraph-server" "/editions/$COGNIGRAPH_EDITION/cognigraph" /out/bin/ \
    && ln -s cognigraph-server /out/bin/cognigraph-entrypoint \
    && chown 10001:10001 /out/data

# Runtime stage: distroless static. CA certificates,
# time zone data and base files; no C library, shell, package manager, curl
# or util-linux. Root start-up and privilege dropping happen inside the server.
FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5 AS runtime
ARG COGNIGRAPH_VERSION=dev
ARG COGNIGRAPH_REVISION=unknown
ARG COGNIGRAPH_EDITION=community
LABEL org.opencontainers.image.source="https://github.com/cognigraphdb/cognigraph" \
    org.opencontainers.image.version="$COGNIGRAPH_VERSION" \
    org.opencontainers.image.revision="$COGNIGRAPH_REVISION" \
    io.cognigraph.edition="$COGNIGRAPH_EDITION"
COPY --from=builder /out/bin/ /usr/local/bin/
COPY --from=builder --chown=10001:10001 /out/data /data
COPY --from=console /ui/dist/ /ui/
COPY LICENSE LICENSE-COMMERCIAL /usr/share/licenses/cognigraph/
USER 10001:10001
ENV COGNIGRAPH_HOST=0.0.0.0 \
    COGNIGRAPH_PORT=3000 \
    COGNIGRAPH_NATIVE_PATH=/data/cognigraph.redb \
    COGNIGRAPH_UI_DIST=/ui \
    COGNIGRAPH_LOG_FORMAT=json \
    COGNIGRAPH_CONTAINER_INIT=1
# Attach persistent /data storage through the deployment platform or docker run.
# Railway rejects Docker's VOLUME instruction; the image must remain portable.
EXPOSE 3000
# The bundled CLI checks liveness and database readiness; no curl is shipped.
# Without --url it probes 127.0.0.1 on COGNIGRAPH_PORT, the port the server
# listens on, so the check follows a changed port.
HEALTHCHECK --interval=15s --timeout=3s --start-period=10s \
    CMD ["/usr/local/bin/cognigraph", "health"]
ENTRYPOINT ["/usr/local/bin/cognigraph-server"]
