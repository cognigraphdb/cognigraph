# Static and glibc container builds under concurrent load

**Date:** 2026-12-04
**Verdict up front:** a static musl build with musl's own allocator is
unusable under concurrent queries. The same build with mimalloc used no more
server CPU than the glibc build in any phase, on both architectures, and
held more memory: about 16% more after the run and 41% more at its peak on
arm64. jemalloc matched mimalloc's speed and held about twice the memory.

## Setup

- **Builds:** Community images from the v2.7.70 tree, whose code is that of
  v2.7.69. "glibc" is the v2.7.69 Dockerfile (`rust:1-slim` builder,
  `base-nossl-debian13` runtime).
  The static builds use `rust:1-alpine`, link statically against musl and
  run on `static-debian13`; they differ only in the server's global
  allocator: musl's own, mimalloc 0.1.52 or tikv-jemallocator 0.6.1.
- **Harness:**
  [`runtime-build-comparison.ts`](../../verification/harnesses/runtime-build-comparison.ts).
  These results were produced with its earlier Python version; the Bun
  harness sends the same requests, byte for byte, and reports in the same
  form. It sends them faster, and the server's CPU for the short point-read
  and search phases rises with the rate, so compare images within runs of
  one harness. Each image starts as the packaged check starts it (read-only root, no
  capabilities, a private volume, authentication on, the persistent Native
  store) and gets the same fixed work over HTTP on a loopback port:
  4,000 documents of 120 words written by 8 clients; then, from 16 clients,
  8,000 point reads, 2,400 CGQL queries (filter, sort, limit 50) and 2,400
  BM25 searches; then 800 Lua scripts from 8 clients, each building and
  sorting 2,000 strings and running one query.
- **Units:** server CPU seconds per phase (user plus system time of the
  server process, read from `/proc/1/stat` through a helper container) and
  resident memory from `/proc/1/status` after the last phase (`VmRSS`) and
  at its peak (`VmHWM`), in MiB. Wall time is recorded too, but the Python
  client bounds it, so CPU is the comparison.
- **Runs:** five rounds, images alternating within each round, a new
  container and volume every time. Tables give the median and, in
  brackets, the lowest and highest round.
- **Machine:** one Apple Silicon laptop, Docker Desktop 29.10.1. arm64
  images ran natively in its Linux VM; amd64 images ran under Rosetta
  emulation.

## linux/arm64, native

Server CPU seconds:

| Phase | glibc | static, musl allocator | static, mimalloc | static, jemalloc |
|---|---|---|---|---|
| Writes | 0.55 (0.53–0.64) | 0.68 (0.60–0.79) | 0.54 (0.47–0.63) | 0.51 (0.45–0.57) |
| Point reads | 0.37 (0.35–0.42) | 0.54 (0.50–0.62) | 0.34 (0.32–0.44) | 0.31 (0.30–0.34) |
| CGQL queries | 8.32 (7.37–8.57) | 607.69 (433.11–725.43) | 6.00 (5.30–6.60) | 6.84 (5.66–7.03) |
| Text searches | 0.62 (0.58–0.68) | 0.91 (0.88–0.98) | 0.50 (0.47–0.61) | 0.50 (0.46–0.67) |
| Lua scripts | 2.19 (2.08–2.38) | 30.77 (29.42–33.89) | 1.66 (1.53–1.77) | 1.75 (1.66–2.36) |

Resident memory, MiB:

| | glibc | static, musl allocator | static, mimalloc | static, jemalloc |
|---|---|---|---|---|
| After the run | 230 (223–231) | 27 (26–28) | 267 (217–300) | 510 (500–541) |
| Peak | 231 (224–232) | 82 (78–84) | 326 (298–336) | 575 (546–591) |

With musl's allocator the CGQL phase also took 62.7 s of wall time against
1.26 s for glibc; the other builds finished it in about one second.

## linux/amd64, emulated

Server CPU seconds:

| Phase | glibc | static, mimalloc |
|---|---|---|
| Writes | 0.81 (0.75–0.96) | 0.79 (0.70–0.86) |
| Point reads | 0.56 (0.53–0.58) | 0.52 (0.48–0.68) |
| CGQL queries | 12.86 (10.99–19.97) | 9.39 (7.86–11.56) |
| Text searches | 0.73 (0.72–0.92) | 0.71 (0.64–0.79) |
| Lua scripts | 3.16 (3.06–3.30) | 2.85 (2.43–3.17) |

Resident memory, MiB:

| | glibc | static, mimalloc |
|---|---|---|
| After the run | 258 (251–296) | 313 (233–379) |
| Peak | 258 (251–296) | 352 (332–392) |

## Reading

- The cost of musl's allocator shows where many threads allocate at once:
  CGQL queries and Lua scripts. Writes and point reads, which allocate
  little per request, barely move.
- mimalloc's median CPU is at or below the glibc build's in every phase on
  both architectures. Where the ranges overlap (writes, point reads, text
  searches on amd64) the builds are not distinguishable by this run.
- The memory difference is the allocator keeping freed memory for reuse.
  The musl allocator's low figure is the other side of the same trade.

## Limits

- One machine, one workload, a store of 4,000 small documents, no vectors,
  no Enterprise features. The figures rank builds for this work; they are
  not throughput or sizing figures for the product.
- amd64 ran under emulation. The comparison between the two amd64 builds
  holds for that emulator; native amd64 hardware was not measured.
- Each run lasts seconds. Memory growth and fragmentation over hours or
  days were not measured.
- jemalloc and musl's allocator were not run on amd64.
- Raw per-round output is not published.
