#!/bin/sh
# The crates one edition's server and CLI are built from, one per line, as
# `name vVERSION|LICENCE`. Used by the image build, which has no Bun, and by
# scripts/third-party-notices.ts.
# Usage: linked-crates.sh community|enterprise [target triple]
set -eu
case "$1" in
  community) features= ;;
  enterprise) features="--features enterprise" ;;
  *) echo "the edition must be community or enterprise" >&2; exit 1 ;;
esac
tree() {
  # shellcheck disable=SC2086 # no quotes: empty means no argument
  cargo tree --locked --no-default-features $features ${target:+--target $target} \
    -p cognigraph-server -p cognigraph-cli --prefix none --format '{p}|{l}' --edges "$1"
}
target=${2:-}
linked=$(tree normal)
built=$(tree normal,build)
printf '%s\n' "$linked"
# A crate named *-src is a build dependency that brings the C source of a
# library, which is then linked: LuaJIT comes this way. The binding also names
# the source of Lua itself, which it does not build when it builds LuaJIT.
printf '%s\n' "$built" | grep -E '^[^ ]+-src v' | grep -v '^lua-src v' || true
