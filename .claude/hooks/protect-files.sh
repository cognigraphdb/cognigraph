#!/bin/bash

set -euo pipefail

hook_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
exec bun "$hook_dir/protect-files.ts"
