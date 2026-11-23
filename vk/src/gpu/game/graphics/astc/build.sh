#!/usr/bin/env bash
# Regenerate this owned shader asset with the existing project's glslc recipe.
# Run from any directory; needs the already-installed shader toolchain.
set -euo pipefail
here="$(dirname -- "$(readlink -f -- "$0")")"
glslc -O --target-env=vulkan1.4 -fshader-stage=compute \
  "$here/decode.comp" -o "$here/decode.comp.spv"
glslc -O --target-env=vulkan1.4 -fshader-stage=compute -DASTC_BLOCK_PLANE \
  "$here/decode.comp" -o "$here/blocks.comp.spv"
glslc -O --target-env=vulkan1.4 -fshader-stage=compute -DASTC_BLOCK_PLANE -DASTC_DIRECT_IMAGE \
  "$here/decode.comp" -o "$here/direct.comp.spv"
for binary in decode.comp.spv blocks.comp.spv direct.comp.spv; do
  spirv-val --target-env vulkan1.4 "$here/$binary"
done
