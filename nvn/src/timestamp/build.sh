#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
glslc -O --target-env=vulkan1.4 -fshader-stage=compute reports.comp -o reports.comp.spv
spirv-val --target-env vulkan1.4 reports.comp.spv
