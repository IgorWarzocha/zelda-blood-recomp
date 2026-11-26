#!/usr/bin/env python3
"""Add the missing Microsoft-to-System-V constant allocator ABI bridge."""
import pathlib
import sys

source, dest = map(pathlib.Path, sys.argv[1:])
text = source.read_text()
def replace(old, new):
    global text
    if text.count(old) != 1:
        raise SystemExit("Pinned ffx-vk-linux source changed: " + old)
    text = text.replace(old, new)

replace("// each Linux function pointer in a description chain swapped for its bridge, put back after", """// The Vulkan SDK returns a struct by value (MS ABI hidden result pointer).
// Let the compiler implement both calling conventions, never cast a SysV callback
// directly to a Windows callback. The Zelda adapter has one context per process.
FfxApiConstantBufferAllocator appConstantAllocator = nullptr;
__attribute__((ms_abi)) FfxApiConstantBufferAllocation msConstantAllocator(void* data, uint64_t size) {
    return appConstantAllocator ? appConstantAllocator(data, size) : FfxApiConstantBufferAllocation{};
}

// each Linux function pointer in a description chain swapped for its bridge, put back after""")
replace("            case FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_VK_DEPRECATED: {", """            case FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_VK_ALLOCATION_CALLBACKS: {
                auto* d = reinterpret_cast<ffxCreateBackendVKAllocationCallbacksDesc*>(h);
                if (d->pfnFfxConstantBufferAllocator) {
                    appConstantAllocator = d->pfnFfxConstantBufferAllocator;
                    swap(reinterpret_cast<void**>(&d->pfnFfxConstantBufferAllocator),
                         reinterpret_cast<void*>(&msConstantAllocator));
                }
                break;
            }
            case FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_VK_DEPRECATED: {""")
dest.write_text(text)
