# v2.7.71 — Static binaries on the distroless static base

- Date: 2026-12-04
- Status: v2.7.71
- Kind: Change

## Changes

[CG-282](../issues/CG-282.md) is resolved under the
[static runtime image decision](../decisions/decision_static_runtime_image.md),
which amends the [distroless runtime decision](../decisions/decision_distroless_runtime.md).

The container image no longer carries a C library. v2.7.69 removed OpenSSL
but kept glibc and a compiler runtime library copied from another image;
every remaining scan finding came from those two, and the next unpatched
library in the base would have blocked releases the way OpenSSL did.

- Both binaries in the image are static musl builds. The builder is
  `rust:1-alpine`; the build fails if a binary needs a loader or a shared
  library.
- The runtime stage starts from `gcr.io/distroless/static-debian13:nonroot`:
  CA certificates, time zone data and base files. The copy of `libgcc_s`
  is gone.
- In musl builds the server uses the mimalloc allocator. musl's own made
  concurrent queries many times slower. Builds for macOS and glibc Linux,
  and all tests, keep the system allocator; the new dependency is compiled
  only for musl.
- The image scan refuses a C library, compiler runtime or OpenSSL package.
  What counts as a blocking vulnerability is unchanged, and no ignore file
  or exception was added.
- A [comparison harness](../verification/harnesses/runtime-build-comparison.py)
  and its [2026-12-04 result](../research/benchmarks/runtime-build-comparison-2026-12-04.md)
  are published.

**Behaviour change, container image only:**

- The image holds 6 Debian packages and no library. Anything layered on it
  that relied on glibc or `libgcc_s` has to bring its own.
- The server holds more memory than before: in the comparison about 16%
  more after the run and 41% more at its peak on arm64. Tight memory limits
  need that margin.
- Host names are resolved by musl from `/etc/hosts` and the DNS servers in
  `/etc/resolv.conf`; there is no name-service switch.

The HTTP API, the CLI, settings, ports, paths, user and health check are
unchanged.

## Verification

The three new tests for the scan rule (C library, compiler runtime, every
refused package named once) failed before the rule was written;
`python3 -m pytest scripts/tests` passes (196 tests).

On the v2.7.71 tree, linux/arm64 and macOS on Apple Silicon:

- `python3 scripts/verify.py --suite ci` passes: formatting, Clippy and
  tests in both editions (964 Community and 1,196 Enterprise tests, 2
  ignored in each), console, Native, Helm, advisory, dependency and
  documentation gates.
- `python3 scripts/verify.py --suite docker` passes: both images build
  static, scan with no findings and six packages, and pass the packaged
  server and CLI checks, container start-up (root rejection, UID and
  capabilities, private volume, restart, shutdown), HEALTHCHECK and the
  live Helm backup checks.
- `python3 scripts/check-platform-smoke.py` passes for both editions, so
  the macOS build is unaffected by the musl-only dependency.

linux/amd64, under emulation on the same machine: both editions build
static; the packaged check passes for both; the bundled CLI completes an
HTTPS request; the scan gate accepts both images with no findings.

Allocator: five alternating rounds per architecture with the published
harness. Medians of server CPU seconds for 2,400 concurrent CGQL queries
on arm64: glibc 8.32, static with musl's allocator 607.69, static with
mimalloc 6.00, static with jemalloc 6.84. Peak resident memory: 231, 82,
326 and 575 MiB. On emulated amd64, glibc against static with mimalloc:
12.86 and 9.39 CPU seconds, 258 and 352 MiB. All phases, ranges and limits
are in the comparison.

The lockfile also takes `cc` 1.13.0 and `find-msvc-tools` 0.1.17, both
build-time crates published during the day, which the dependency
freshness gate requires.

Limits: the Docker suite cannot run amd64 images on an arm64 host, so the
native amd64 suite is CI's on the next push. Native amd64 hardware and
memory over long runs were not measured. The musl-only allocator code is
compiled by the image build and not by Clippy, which runs on glibc and
macOS hosts.
