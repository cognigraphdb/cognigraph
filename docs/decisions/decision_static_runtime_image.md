# Decision: static binaries on the distroless static base, with mimalloc in the server

Status: accepted and implemented 2026-12-04 for [CG-282](../issues/CG-282.md).
Amends the runtime base of the
[distroless runtime decision](decision_distroless_runtime.md) (its item 1 and
the CG-281 amendment). Root start-up, paths, health check and verification
in that record are unchanged.

## Context

[CG-281](../issues/CG-281.md) removed OpenSSL from the image after an
unpatched copy in the base blocked every candidate. The image still carried
glibc and a compiler runtime library copied out of another image, only
because the binaries linked them dynamically. Every finding the image scan
still reported came from those two, and the next unpatched library in the
base would block the same way. Distroless publishes no `cc` image without
OpenSSL, so the copy step had no cleaner form.

A static binary needs no library from the image at all. Two things stood in
the way and were measured on 2026-12-04
([comparison](../research/benchmarks/runtime-build-comparison-2026-12-04.md)):

- LuaJIT calls `__clear_cache` from libgcc, which a static musl link on
  arm64 does not pull in by itself.
- musl's allocator takes one lock for all threads. With it the static
  server needed about 70 times the CPU of the glibc build for the same
  concurrent CGQL queries and about 14 times for Lua scripts.

## Decision

1. **Runtime base.** `gcr.io/distroless/static-debian13:nonroot`, pulled on
   every build: CA certificates, time zone data, base files, the same
   `nonroot` user. No C library, no compiler runtime, no OpenSSL. The image
   adds two binaries, the console assets and the licenses.
2. **Static build.** The builder is `rust:1-alpine`, whose toolchain targets
   musl and links statically. `RUSTFLAGS` names libgcc for the LuaJIT
   symbol. The build stage fails if either binary has a program interpreter
   or a needed shared library, so a dynamic binary can never reach an image
   that has no loader.
3. **Allocator.** In musl builds the server's global allocator is mimalloc
   (`mimalloc` 0.1, default features off). The dependency and the allocator
   are compiled only when the target environment is musl: macOS, glibc
   Linux and every test build keep the system allocator and are unchanged.
   The CLI keeps musl's allocator; it handles one request per run on one
   thread.
4. **Scan rule.** The image scan refuses an image that carries a C library
   (glibc or musl), a compiler runtime (`libgcc`, `libstdc++`, `libgomp`,
   `gcc-N-base`) or OpenSSL package. Nothing in the image could load one,
   and each would tie releases to its upstream rebuild schedule again. The
   scan still requires a Debian package inventory, which the static base
   has.

## Why mimalloc

Same work, four Community builds, linux/arm64, medians of five alternating
rounds; server CPU seconds read from `/proc`:

| Build | CGQL queries | Lua scripts | Text searches | Memory after | Peak memory |
|---|---|---|---|---|---|
| glibc (previous image) | 8.3 s | 2.2 s | 0.62 s | 230 MiB | 231 MiB |
| static, musl allocator | 608 s | 30.8 s | 0.91 s | 27 MiB | 82 MiB |
| static, mimalloc | 6.0 s | 1.7 s | 0.50 s | 267 MiB | 326 MiB |
| static, jemalloc | 6.8 s | 1.8 s | 0.50 s | 510 MiB | 575 MiB |

mimalloc used no more CPU than the glibc build in any phase and held less
than half the memory of jemalloc. jemalloc also fixes its page size when it
is built, a known hazard on arm64 kernels with larger pages. The figures,
the harness and their limits are in the comparison; they rank builds on one
machine and are not product performance claims.

## Rejected

- **Staying on `base-nossl` with copied libgcc.** Works, keeps the exposure
  described under Context.
- **`cgr.dev/chainguard/glibc-dynamic`.** Runs the existing binaries
  unchanged and scanned clean, but it leaves Debian, which the scan gate
  requires, and moves the image to a different publisher than the one the
  owner chose.
- **Static linking against glibc.** glibc resolves host names through
  modules it loads at run time, which a static binary cannot rely on.
- **musl's own allocator, or jemalloc.** See the table.

## Consequences

- The image holds 6 Debian packages, none of them a library. The
  advisory dispositions for glibc in the
  [2026-09-23 review](../verification/container-security-2026-09-23.md) no
  longer describe anything the image ships.
- The server in the image holds more memory than the glibc build did: in
  the comparison about one sixth more after the run and about two fifths
  more at its peak. Memory limits sized closely to the old image need
  that margin.
- Host names are resolved by musl: `/etc/hosts` and the DNS servers of
  `/etc/resolv.conf`, with no name-service switch.
- Anything layered on the image that expected a C library has to bring its
  own.
- Not measured: memory over long runs, and native amd64 hardware (amd64 was
  built and run under emulation only). Revisit the allocator if either
  shows a problem.
- The owner chose the direction (CG-282, 2026-12-04). The allocator and the
  musl-only scope were chosen from the measurement during implementation
  and are the owner's to confirm.
