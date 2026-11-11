#!/usr/bin/env bash
set -euo pipefail
here="$(dirname -- "$(readlink -f -- "$0")")"
glslc -O --target-env=vulkan1.4 -fshader-stage=compute \
  "$here/lookup.comp" -o "$here/lookup.comp.spv"
