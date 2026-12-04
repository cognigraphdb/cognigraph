# Decision: a distroless runtime with root start-up inside the server

Status: accepted and implemented 2026-09-23 for [CG-81](../issues/CG-81.md).
Amends the runtime part of the
[container vulnerability gate](decision_container_vulnerability_gate.md).

## Context

After CG-80 every image scan was clean of fixable findings, but 229
unfixable pairs (51 high) remained. Measured on 2026-09-23, 36 of the high
pairs came from util-linux and 8 from curl, the rest from ncurses, systemd,
acl and perl. The image needed `curl` only for its HEALTHCHECK and util-linux
only for `setpriv` in the Railway root start-up script; the other packages are
Essential in Debian and cannot be removed from `debian:stable-slim`. Dropping
curl alone would have left 43 high pairs.

## Decision

1. **Runtime base (owner choice).** `gcr.io/distroless/cc-debian13:nonroot`,
   pulled on every build like the former `debian:stable-slim`, so fixes arrive
   through the same `--pull` policy and the fixable-finding gate still blocks.
   It has glibc and CA certificates and no shell, package manager, curl,
   util-linux or Perl. The scan drops to 22 pairs, none high.
2. **Root start-up in Rust.** The image sets `COGNIGRAPH_CONTAINER_INIT=1`.
   Only with that marker and only as root, `cognigraph-server` enforces the
   former script's contract before starting any thread: exact Railway
   `/data` mount and Native path, no symlinks, create `/data/native` once as
   `10001:10001` mode 0700 and never repair an existing one. It then drops to
   UID/GID 10001 with no supplementary groups, empty effective, permitted,
   inheritable and ambient capability sets and `no_new_privs`, and verifies
   the result. Without the marker (bare binaries) or as non-root, nothing
   changes. Messages are unchanged, so operators see the same refusals.
3. **Paths.** The entrypoint is `/usr/local/bin/cognigraph-server`;
   `/usr/local/bin/cognigraph-entrypoint` remains as an alias so Railway's
   existing start-command override keeps working. The shell script is gone.
4. **Health.** The HEALTHCHECK runs the bundled `cognigraph health`, which
   checks `/health` and `/health/database`; a disconnected database now
   marks the container unhealthy.
5. **Verification without a shell.** Container checks read
   `/proc/1/status`, volume ownership and files through a digest-pinned
   busybox helper that shares the PID namespace or volume, and through
   `docker cp`. They now also assert GID, groups, all four capability sets
   and a healthy HEALTHCHECK.
6. **Dispositions, not suppressions.** Every remaining finding is reviewed in
   the [dated record](../verification/container-security-2026-09-23.md)
   against the libraries the binaries actually load and the glibc functions
   they import. No ignore or VEX file is added.

## Consequences

- Operators cannot `docker exec` a shell into the image; debugging uses the
  CLI or a helper container sharing the process or volume, as documented.
- The privilege-dropping code is now CogniGraph's to maintain; its behavior
  is covered by unit tests for the decision and provisioning logic and by
  real container checks on every Docker suite run.
- Revisit if the distroless project stops publishing Debian 13 images, if a
  future feature needs a runtime tool that only a full distribution provides,
  or when a static (musl or `static-debian13`) build becomes practical.

## Amendment, 2026-12-04 (CG-281)

Item 1 named `gcr.io/distroless/cc-debian13:nonroot` as the runtime base. It
is replaced by `gcr.io/distroless/base-nossl-debian13:nonroot` plus the
compiler runtime library. Everything else in this record stands.

**Why.** The `cc` image ships `libssl3t64`. When Debian fixed 13 OpenSSL
vulnerabilities and the image had not yet been rebuilt, the fixable-finding
gate blocked every candidate on both architectures
([CG-281](../issues/CG-281.md)). The gate was correct. The binaries do not
load OpenSSL: they link `libc`, `libm` and `libgcc_s` only and use rustls.
Shipping it bought nothing and tied every merge to the upstream rebuild
schedule of a library nothing uses.

**What.**

1. The runtime stage starts from `base-nossl-debian13:nonroot`: glibc, CA
   certificates, time zone data, the same `nonroot` user, working directory
   and environment, and no OpenSSL. It is pulled on every build, as before.
2. `libgcc_s.so.1` comes from the `cc` image of the same project, as the two
   Debian packages that hold it (`libgcc-s1` and `gcc-14-base`): their files
   at their original paths and their records under
   `/var/lib/dpkg/status.d`, so the image scan inventories and checks them
   like any other package. The `cc` image is pulled on every build too.
3. `libstdc++6`, `libgomp1`, `libzstd1` and `zlib1g` are no longer shipped
   either; the 2026-09-23 record already found that nothing loads them.
4. The image scan refuses an image that carries an OpenSSL package. A
   feature that needs OpenSSL at run time has to change that rule on
   purpose.

**Rejected.** Waiting for the upstream rebuild leaves the next advisory to
block the same way. An ignore entry or an exception in the gate contradicts
item 6. Copying `libgcc_s` from the Rust builder image would put a file in
the runtime that no package record describes. A static build remains the
"revisit" case above.

**Consequences.** The image has 9 packages instead of 14 and is smaller. A
dependency that starts to link a system library other than glibc or
`libgcc_s` now fails the container start-up checks of the Docker suite,
where before the `cc` image might have happened to provide it. The original
base was an owner choice; this amendment was made to unblock the required
check and is the owner's to reverse.

## Amendment, 2026-12-04 (CG-282)

The runtime base and the copied compiler runtime library of the CG-281
amendment are replaced by static binaries on
`gcr.io/distroless/static-debian13:nonroot`, the "revisit" case named under
Consequences. The [static runtime image decision](decision_static_runtime_image.md)
holds the base, the build, the allocator and the scan rule. Items 2 to 6 of
this record stand; the advisory dispositions of item 6 that concern glibc
no longer describe anything the image ships.
