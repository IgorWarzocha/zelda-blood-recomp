#!/usr/bin/env bash
set -euo pipefail

# Run from a pristine checkout of the bridge's pinned revision. Requires bindgen 0.73.2.
bridge=$(realpath "${1:?usage: generate-bindings.sh FFX_VK_LINUX_CHECKOUT}")
revision=e1d5a415ed78dd5db7c6d00258d06acccb424307
[[ $(git -C "$bridge" rev-parse HEAD) == "$revision" && -z $(git -C "$bridge" status --porcelain) ]]
here=$(dirname "$(realpath "$0")")

"${BINDGEN:-bindgen}" "$here/sdk-bindings.h" \
    --rust-target 1.85 --rust-edition 2024 --with-derive-default --no-doc-comments \
    --wrap-unsafe-ops --no-prepend-enum-name \
    --dynamic-loading Bridge --dynamic-link-require-all \
    --allowlist-function 'ffx(vk(Load|Error|Fsr4Model)|CreateContext|Query|Dispatch|DestroyContext)' \
    --allowlist-type 'ffx(CreateBackendVKDesc|CreateContextDescUpscale(Version)?|DispatchDescUpscale|OverrideVersion|QueryDescGetVersions|QueryGetProviderVersion|QueryDescUpscaleGetResourceRequirements)' \
    --allowlist-type 'SdkDescriptor|FfxApi(Resource(Type|Usage|State|Flags)|SurfaceFormat|CreateContextUpscaleFlags|QueryResourceIdentifiers|ReturnCodes)' \
    --allowlist-var 'FFX_API_(QUERY_DESC_TYPE_(GET_VERSIONS|GET_PROVIDER_VERSION)|DESC_TYPE_OVERRIDE_VERSION)' \
    --blocklist-type 'Vk(Device|PhysicalDevice)(_T)?|PFN_vk(VoidFunction|GetDeviceProcAddr)' \
    --raw-line '// Generated from MIT-licensed headers in DuIslingr/ffx-vk-linux (Copyright (c) 2026 DuIslingr)' \
    --raw-line '// and AMD FidelityFX SDK 2.4 public Vulkan headers (Copyright (c) 2026 Advanced Micro Devices, Inc.).' \
    --raw-line '// Full MIT notices and SDK binary terms: see `fsr/THIRD_PARTY_NOTICES.md`.' \
    --raw-line '#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code)]' \
    --raw-line 'use ash::vk::{Device as VkDevice, PhysicalDevice as VkPhysicalDevice};' \
    --raw-line 'type PFN_vkGetDeviceProcAddr = Option<ash::vk::PFN_vkGetDeviceProcAddr>;' \
    -- -x c++ -std=c++20 --target=x86_64-unknown-linux-gnu \
    -I"$bridge/include" -I"$bridge/third_party/ffx/api/include" -I"$bridge/third_party/ffx/upscalers/include"
