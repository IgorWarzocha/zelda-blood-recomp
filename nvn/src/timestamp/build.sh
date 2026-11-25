#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
glslangValidator -V --target-env vulkan1.3 -Os reports.comp -o reports.comp.spv
glslangValidator -V --target-env vulkan1.3 -Os -DNVN_COUNTERS_ONLY=1 reports.comp -o reports-counts.comp.spv
spirv-val --target-env vulkan1.3 reports.comp.spv
spirv-val --target-env vulkan1.3 reports-counts.comp.spv
