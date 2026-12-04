# v2.7.70 — Static runtime image tracked as CG-282

- Date: 2026-12-04
- Status: v2.7.70
- Kind: Documentation

## Changes

[CG-282](../issues/CG-282.md) is opened: build static binaries and ship them
on `gcr.io/distroless/static-debian13:nonroot`, so the runtime image carries
no C library at all. It follows from [CG-281](../issues/CG-281.md), which
removed OpenSSL but kept glibc and a copied compiler runtime library.

The ticket records what a Dockerfile-only probe on linux/arm64 showed: the
static build passes the whole Docker suite unchanged, and it needs a
replacement memory allocator before it can ship, because musl's own is far
slower under concurrent reads. An allocator decision and a published
measurement on both architectures are part of its acceptance.

No code, image or behaviour changes.

## Verification

`python3 scripts/issue.py check`, `python3 scripts/check-docs.py`,
`python3 scripts/check-decision-index.py` and
`python3 scripts/check-public-distribution.py` pass. The registry has 122
Resolved, 1 Closed without change and 159 Open issues.

Limits: the probe behind the ticket ran on linux/arm64 only and its load
check is not a benchmark; the ticket says so.
