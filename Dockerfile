# Console assets are served by the Rust binary at the same origin.
# Base images are pinned by digest; scripts/check-base-images.ts reports a
# pin that has fallen behind its tag.
FROM oven/bun:latest@sha256:01967713f1169462f5d7a800801b3371a1061262bb44b9425a9049cee5d8eed8 AS console
WORKDIR /ui
COPY ui/package.json ui/bun.lock ./
RUN bun install --frozen-lockfile
COPY ui/index.html ui/build.ts ./
COPY ui/src/ src/
RUN bun run build

# Build stage. Alpine's Rust targets musl and links both binaries statically,
# so the runtime image needs no C library.
FROM rust:1-alpine@sha256:1906bb6dd3d6de828a5b0707f06fb35c1f1de4e79c3bceb0193df54e7caa6d32 AS builder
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
# What the licence notices of the runtime are made of: the crates in each
# edition, the notice files of the unpacked crates, and the file Rust ships
# for its standard library.
COPY scripts/linked-crates.sh scripts/
RUN mkdir -p /notices/crates \
    && for edition in community enterprise; do \
         CARGO_NET_OFFLINE=true sh scripts/linked-crates.sh "$edition" > "/notices/$edition.txt" || exit 1; \
       done \
    && cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" /notices/rust-standard-library.html \
    && cd /usr/local/cargo/registry/src \
    && find . -mindepth 2 -maxdepth 2 -type d | (cd /notices/crates && xargs mkdir -p) \
    && find . -type f \( -iname 'licen[cs]e*' -o -iname '*[-_]licen[cs]e*' -o -iname 'copying*' -o -iname 'copyright*' \
         -o -iname 'unlicense*' -o -iname 'notice*' -o -iname 'authors*' \) > /tmp/notice-files \
    && tar -cf - -T /tmp/notice-files | tar -xf - -C /notices/crates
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

# The notices of the libraries in this edition and in the console. A library
# without one fails the build.
FROM console AS notices
ARG COGNIGRAPH_EDITION=community
WORKDIR /app
COPY licenses/ licenses/
COPY scripts/third-party-notices.ts scripts/
COPY scripts/lib/notices.ts scripts/lib/
COPY scripts/policies/notice-exceptions.json scripts/policies/
COPY --from=builder /notices/ /notices/
RUN bun scripts/third-party-notices.ts --crates "/notices/$COGNIGRAPH_EDITION.txt" \
      --registry /notices/crates --console /ui --output /out/THIRD-PARTY-NOTICES.txt \
    && cp /notices/rust-standard-library.html /out/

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
# Whatever mode the files have here, the runtime user can read them. The mode
# would also go to a folder that the line creates, and nobody could enter it:
# the notices come first and create it.
COPY --from=notices /out/ /usr/share/licenses/cognigraph/
COPY --chmod=0644 LICENSE LICENSE-COMMERCIAL crates/cognigraph-lua/LICENSE-LUAJIT /usr/share/licenses/cognigraph/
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
