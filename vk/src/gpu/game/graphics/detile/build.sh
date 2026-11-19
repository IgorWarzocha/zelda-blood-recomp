#!/usr/bin/env bash
# Regenerate this owned shader asset with the existing project's glslc recipe.
# Run from any directory; needs the already-installed shader toolchain.
set -euo pipefail
here="$(dirname -- "$(readlink -f -- "$0")")"
glslc -O --target-env=vulkan1.4 -fshader-stage=compute \
  "$here/detile.comp" -o "$here/detile.comp.spv"
glslc -O --target-env=vulkan1.3 -fshader-stage=compute \
  "$here/alias.comp" -o "$here/alias.comp.spv"
