#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
glslc -O --target-env=vulkan1.4 -fshader-stage=compute compare.comp -o compare.comp.spv
spirv-val --target-env vulkan1.4 compare.comp.spv
