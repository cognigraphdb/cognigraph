# v2.7.69 — The runtime image no longer ships OpenSSL

- Date: 2026-12-04
- Status: v2.7.69
- Kind: Fix

## Changes

[CG-281](../issues/CG-281.md) is resolved under the
[2026-12-04 amendment](../decisions/decision_distroless_runtime.md#amendment-2026-12-04-cg-281)
to the distroless runtime decision.

The required image scan failed on every candidate, on both architectures:
the runtime base `gcr.io/distroless/cc-debian13:nonroot` still carried
`libssl3t64` 3.5.9 after Debian published 3.5.10 with 13 fixes. The gate was
right to block. Neither binary loads OpenSSL; they link `libc`, `libm` and
`libgcc_s` and use rustls.

- The runtime stage starts from
  `gcr.io/distroless/base-nossl-debian13:nonroot`, the same distroless
  Debian 13 runtime without OpenSSL, with the same user and environment.
- `libgcc_s.so.1` is taken from the `cc` image as its two Debian packages
  (`libgcc-s1`, `gcc-14-base`), files and package records together, so the
  scan still inventories it.
- `libstdc++6`, `libgomp1`, `libzstd1` and `zlib1g` are no longer shipped
  either. Nothing loaded them.
- The image scan has one more rule: an image that carries an OpenSSL package
  does not qualify. What counts as a blocking vulnerability is unchanged, and
  no ignore file or exception was added.

**Behaviour change:** none for the server or the CLI. The image holds 9
Debian packages instead of 14. Anything layered on top of the image that
relied on its `libssl`, `libstdc++`, `libgomp`, `libzstd` or `zlib` has to
bring its own.

## Verification

Cause: read from the failed "Packaged editions and Helm backups" jobs
(amd64 and arm64) of 2026-12-04: 57 findings and 13 fixable per edition, all
`libssl3t64`. Reproduced locally with Trivy 0.76.2 and a vulnerability
database updated 2026-12-04 07:08 UTC: the old base scans with 13 fixable
findings, the new base with none. The first local runs had passed only
because the local database predated the fix.

After the change, on local arm64 builds of 2.7.69:
`python3 scripts/verify.py --suite docker` passes. Both editions scan with
28 findings and none fixable; the packaged server and CLI checks, container
start-up (root rejection, UID and capabilities, private volume, restart,
shutdown), HEALTHCHECK and the live Helm backup checks pass in both
editions. The new image differs from its base only by the added files; no
shared path changed mode or owner; it holds no `libssl` or `libcrypto` file.
The bundled CLI, run inside the new image against a public HTTPS site,
completed the TLS handshake and received an HTTP answer, so the CA
certificates and compiled-in TLS work without the library.

`python3 -m pytest scripts/tests` passes (192 tests); the three new tests
for the OpenSSL rule failed before the rule was added.

Limits: the amd64 images were not built locally; the CI jobs build and scan
them. Findings without a fix remain in the scan reports; this is not a
zero-CVE claim.
