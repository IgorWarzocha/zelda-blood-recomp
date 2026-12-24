#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <unistd.h>
#include <vulkan/vulkan.h>

/* ============================================================================
 * Flat C-ABI structs mirrored by `blood/vk/src/raw_ffi.blood`.
 * ============================================================================ */

typedef struct {
    uint64_t physical_device;
    uint32_t api_version;
    uint32_t driver_version;
    uint32_t vendor_id;
    uint32_t device_id;
    uint32_t device_type;
    uint32_t driver_id;
    uint32_t max_image_dimension_2d;
    uint32_t max_bound_descriptor_sets;
    uint32_t max_push_constants_size;
    uint32_t max_sampler_allocation_count;
    float max_sampler_anisotropy;
    float timestamp_period;
    uint32_t subgroup_size;
    uint32_t min_subgroup_size;
    uint32_t max_subgroup_size;
    uint32_t subgroup_supported_stages;
    uint32_t subgroup_supported_ops;
    uint32_t required_subgroup_size_stages;
    uint32_t max_compute_subgroups;
    uint64_t min_uniform_buffer_offset_alignment;
    uint64_t min_storage_buffer_offset_alignment;
    uint64_t max_memory_allocation_size;
    uint64_t max_buffer_size;
    uint64_t device_uuid_lo;
    uint64_t device_uuid_hi;
    uint64_t driver_uuid_lo;
    uint64_t driver_uuid_hi;
    uint64_t pipeline_cache_uuid_lo;
    uint64_t pipeline_cache_uuid_hi;
} ZvkrAdapterInfo;

typedef struct {
    uint32_t maintenance8;
    uint32_t maintenance5;
    uint32_t maintenance10;
    uint32_t cooperative_matrix;
    uint32_t cooperative_matrix_f16_16x16x16;
    uint32_t descriptor_heap;
    uint32_t device_fault_khr;
    uint32_t device_fault_ext;
    uint32_t device_fault_report_masked;
    uint32_t device_fault_lost_on_masked;
    uint32_t shading_rate_pipeline;
    uint32_t shading_rate_primitive;
    uint32_t shading_rate_attachment;
    uint32_t buffer_device_address;
    uint32_t timeline_semaphore;
    uint32_t dynamic_rendering;
    uint32_t dynamic_rendering_local_read;
    uint32_t extended_dynamic_state2;
    uint32_t extended_dynamic_state2_logic_op;
    uint32_t extended_dynamic_state3_bits;
    uint32_t shader_fma_float16;
    uint32_t shader_fma_float32;
    uint32_t shader_float16;
    uint32_t shader_int8;
    uint32_t storage_buffer8;
    uint32_t storage_buffer16;
    uint32_t preserved_float16;
    uint32_t denorm_flush_32;
    uint32_t shader_int64;
    uint32_t mesh_shader;
    uint32_t task_shader;
    uint32_t provoking_vertex_last;
    uint32_t depth_clip_control;
    uint32_t null_descriptor;
    uint32_t index_type_uint8;
    uint32_t calibrated_timestamps;
    uint32_t memory_budget;
    uint32_t graphics_pipeline_library;
    uint32_t vertex_input_dynamic_state;
    uint32_t vulkan_memory_model;
    uint32_t pipeline_creation_cache_control;
    uint32_t swapchain;
    uint32_t physical_device_drm;
} ZvkrFeatureProbe;

typedef struct {
    uint32_t index;
    uint32_t queue_flags;
    uint32_t queue_count;
    uint32_t timestamp_valid_bits;
} ZvkrQueueFamilyInfo;

typedef struct {
    uint32_t property_flags;
    uint32_t heap_index;
} ZvkrMemoryTypeInfo;

typedef struct {
    uint64_t size;
    uint32_t flags;
    uint32_t _pad;
} ZvkrMemoryHeapInfo;

typedef struct {
    uint32_t memory_type_count;
    uint32_t memory_heap_count;
    ZvkrMemoryTypeInfo types[32];
    ZvkrMemoryHeapInfo heaps[16];
} ZvkrMemoryProps;

typedef struct {
    uint64_t sampler_alignment;
    uint64_t resource_alignment;
    uint64_t max_sampler_size;
    uint64_t max_resource_size;
    uint64_t sampler_reserved;
    uint64_t resource_reserved;
    uint64_t sampler_size;
    uint64_t image_size;
    uint64_t buffer_size;
    uint64_t sampler_descriptor_alignment;
    uint64_t image_descriptor_alignment;
    uint64_t buffer_descriptor_alignment;
    uint64_t max_push_data;
    uint32_t max_embedded_samplers;
    uint32_t sparse;
} ZvkrDescriptorHeapProps;

typedef struct {
    uint32_t min_texel_width;
    uint32_t min_texel_height;
    uint32_t nontrivial_combiners;
    uint32_t shader_sample_mask;
    uint32_t rate_count;
    uint32_t _pad;
    uint32_t rate_widths[16];
    uint32_t rate_heights[16];
    uint32_t rate_samples[16];
} ZvkrShadingRateProps;

typedef struct {
    uint32_t min_image_count;
    uint32_t max_image_count;
    uint32_t current_width;
    uint32_t current_height;
    uint32_t min_width;
    uint32_t min_height;
    uint32_t max_width;
    uint32_t max_height;
    uint32_t current_transform;
    uint32_t supported_composite_alpha;
    uint32_t supported_usage_flags;
    uint32_t _pad;
} ZvkrSurfaceCaps;

typedef struct {
    uint32_t format;
    uint32_t color_space;
} ZvkrSurfaceFormat;

typedef struct {
    uint32_t has_primary;
    uint32_t has_render;
    int64_t primary_major;
    int64_t primary_minor;
    int64_t render_major;
    int64_t render_minor;
} ZvkrDrmProps;

typedef struct {
    uint32_t flags;
    uint32_t address_kind;
    uint64_t group;
    uint64_t fault_address;
    uint64_t instruction_address;
    uint64_t vendor_code;
    uint64_t vendor_data;
} ZvkrFaultReport;

typedef struct {
    uint64_t gpu_ticks;
    uint64_t max_deviation_ns;
    int32_t result;
    uint32_t _pad;
} ZvkrCalibratedSample;

typedef struct {
    uint32_t graphics_family;
    uint32_t graphics_queue_count;
    uint32_t compute_family;
    uint32_t has_compute_family;
    uint32_t enable_swapchain;
    uint32_t enable_bda;
    uint32_t enable_timeline_semaphore;
    uint32_t enable_dynamic_rendering;
    uint32_t enable_maintenance8;
    uint32_t enable_descriptor_heap;
    uint32_t enable_device_fault_khr;
    uint32_t enable_device_fault_ext;
    uint32_t enable_shading_rate;
    uint32_t enable_extended_dynamic_state3;
    uint32_t enable_shader_fma;
    uint32_t enable_calibrated_timestamps;
    uint32_t enable_cooperative_matrix;
    uint32_t enable_float16_int8;
} ZvkrDeviceCreateSpec;

typedef struct {
    uint64_t size;
    uint64_t alignment;
    uint32_t memory_type_bits;
    uint32_t _pad;
} ZvkrMemoryReqs;

/* ============================================================================
 * Helpers
 * ============================================================================ */

static void uuid_to_u64s(const uint8_t uuid[16], uint64_t *lo, uint64_t *hi) {
    uint64_t a = 0, b = 0;
    memcpy(&a, uuid, 8);
    memcpy(&b, uuid + 8, 8);
    *lo = a;
    *hi = b;
}

static int has_ext_in_list(const VkExtensionProperties *exts, uint32_t count, const char *name) {
    for (uint32_t i = 0; i < count; i++) {
        if (strcmp(exts[i].extensionName, name) == 0) {
            return 1;
        }
    }
    return 0;
}

static uint32_t copy_cstr_to_buf(const char *src, uint8_t *dst, uint64_t cap) {
    if (!src || !dst || cap == 0) return 0;
    size_t n = strlen(src);
    if (n > (size_t)cap) n = (size_t)cap;
    memcpy(dst, src, n);
    return (uint32_t)n;
}

/* ============================================================================
 * Instance
 * ============================================================================ */

uint32_t zvkr_header_api_version(void) {
    return VK_HEADER_VERSION_COMPLETE;
}

int32_t zvkr_enumerate_instance_version(uint32_t *out_version) {
    uint32_t v = VK_API_VERSION_1_0;
    VkResult r = vkEnumerateInstanceVersion(&v);
    if (out_version) *out_version = v;
    return (int32_t)r;
}

int32_t zvkr_has_instance_extension(const char *name) {
    if (!name) return 0;
    uint32_t count = 0;
    if (vkEnumerateInstanceExtensionProperties(NULL, &count, NULL) != VK_SUCCESS || count == 0) {
        return 0;
    }
    VkExtensionProperties *props = (VkExtensionProperties *)calloc(count, sizeof(VkExtensionProperties));
    if (!props) return 0;
    int found = 0;
    if (vkEnumerateInstanceExtensionProperties(NULL, &count, props) == VK_SUCCESS) {
        found = has_ext_in_list(props, count, name);
    }
    free(props);
    return found;
}

int32_t zvkr_create_instance(
    uint32_t api_version,
    const char *app_name,
    const char *extensions_nl,
    uint64_t *out_instance
) {
    if (!out_instance) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    *out_instance = 0;

    const char *ext_ptrs[64];
    uint32_t ext_count = 0;
    char *copy = NULL;

    if (extensions_nl && extensions_nl[0] != '\0') {
        size_t len = strlen(extensions_nl);
        copy = (char *)malloc(len + 1);
        if (!copy) return (int32_t)VK_ERROR_OUT_OF_HOST_MEMORY;
        memcpy(copy, extensions_nl, len + 1);
        char *p = copy;
        while (*p && ext_count < 64) {
            char *start = p;
            while (*p && *p != '\n') p++;
            if (*p == '\n') {
                *p = '\0';
                p++;
            }
            if (start[0] != '\0') {
                int dup = 0;
                for (uint32_t i = 0; i < ext_count; i++) {
                    if (strcmp(ext_ptrs[i], start) == 0) {
                        dup = 1;
                        break;
                    }
                }
                if (!dup) {
                    ext_ptrs[ext_count++] = start;
                }
            }
        }
    }

    VkApplicationInfo app = {0};
    app.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO;
    app.pApplicationName = (app_name && app_name[0]) ? app_name : "zelda-blood";
    app.applicationVersion = 1;
    app.pEngineName = "zelda-blood";
    app.engineVersion = 1;
    app.apiVersion = api_version;

    VkInstanceCreateInfo ci = {0};
    ci.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO;
    ci.pApplicationInfo = &app;
    ci.enabledExtensionCount = ext_count;
    ci.ppEnabledExtensionNames = ext_count > 0 ? ext_ptrs : NULL;

    VkInstance inst = VK_NULL_HANDLE;
    VkResult rc = vkCreateInstance(&ci, NULL, &inst);
    free(copy);
    if (rc == VK_SUCCESS) {
        *out_instance = (uint64_t)(uintptr_t)inst;
    }
    return (int32_t)rc;
}

void zvkr_destroy_instance(uint64_t instance_raw) {
    if (instance_raw != 0) {
        vkDestroyInstance((VkInstance)(uintptr_t)instance_raw, NULL);
    }
}

/* ============================================================================
 * Physical Devices & Feature Probing
 * ============================================================================ */

int32_t zvkr_enumerate_physical_devices(
    uint64_t instance_raw,
    uint64_t *out_devices,
    uint64_t max_devices,
    uint32_t *out_count
) {
    if (out_count) *out_count = 0;
    if (instance_raw == 0) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    VkInstance inst = (VkInstance)(uintptr_t)instance_raw;
    uint32_t count = 0;
    VkResult rc = vkEnumeratePhysicalDevices(inst, &count, NULL);
    if (rc != VK_SUCCESS) return (int32_t)rc;
    if (count == 0) return (int32_t)VK_SUCCESS;
    VkPhysicalDevice *devs = (VkPhysicalDevice *)calloc(count, sizeof(VkPhysicalDevice));
    if (!devs) return (int32_t)VK_ERROR_OUT_OF_HOST_MEMORY;
    rc = vkEnumeratePhysicalDevices(inst, &count, devs);
    if (rc == VK_SUCCESS || rc == VK_INCOMPLETE) {
        uint32_t n = count;
        if ((uint64_t)n > max_devices) n = (uint32_t)max_devices;
        for (uint32_t i = 0; i < n; i++) {
            out_devices[i] = (uint64_t)(uintptr_t)devs[i];
        }
        if (out_count) *out_count = n;
    }
    free(devs);
    return (int32_t)rc;
}

int32_t zvkr_probe_adapter(
    uint64_t physical_raw,
    ZvkrAdapterInfo *out_info,
    uint8_t *name_buf,
    uint64_t name_cap,
    uint32_t *out_name_len,
    uint8_t *driver_info_buf,
    uint64_t driver_info_cap,
    uint32_t *out_driver_info_len
) {
    if (physical_raw == 0 || !out_info) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    memset(out_info, 0, sizeof(*out_info));
    VkPhysicalDevice phys = (VkPhysicalDevice)(uintptr_t)physical_raw;

    VkPhysicalDeviceDriverProperties drv = {0};
    drv.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES;

    VkPhysicalDeviceIDProperties idp = {0};
    idp.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ID_PROPERTIES;
    idp.pNext = &drv;

    VkPhysicalDeviceSubgroupProperties sub = {0};
    sub.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SUBGROUP_PROPERTIES;
    sub.pNext = &idp;

    VkPhysicalDeviceSubgroupSizeControlProperties sub_ctrl = {0};
    sub_ctrl.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SUBGROUP_SIZE_CONTROL_PROPERTIES;
    sub_ctrl.pNext = &sub;

    VkPhysicalDeviceMaintenance3Properties m3 = {0};
    m3.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_3_PROPERTIES;
    m3.pNext = &sub_ctrl;

    VkPhysicalDeviceMaintenance4Properties m4 = {0};
    m4.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_4_PROPERTIES;
    m4.pNext = &m3;

    VkPhysicalDeviceProperties2 props2 = {0};
    props2.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2;
    props2.pNext = &m4;

    vkGetPhysicalDeviceProperties2(phys, &props2);

    const VkPhysicalDeviceProperties *p = &props2.properties;
    out_info->physical_device = physical_raw;
    out_info->api_version = p->apiVersion;
    out_info->driver_version = p->driverVersion;
    out_info->vendor_id = p->vendorID;
    out_info->device_id = p->deviceID;
    out_info->device_type = (uint32_t)p->deviceType;
    out_info->driver_id = (uint32_t)drv.driverID;
    out_info->max_image_dimension_2d = p->limits.maxImageDimension2D;
    out_info->max_bound_descriptor_sets = p->limits.maxBoundDescriptorSets;
    out_info->max_push_constants_size = p->limits.maxPushConstantsSize;
    out_info->max_sampler_allocation_count = p->limits.maxSamplerAllocationCount;
    out_info->max_sampler_anisotropy = p->limits.maxSamplerAnisotropy;
    out_info->timestamp_period = p->limits.timestampPeriod;
    out_info->subgroup_size = sub.subgroupSize;
    out_info->min_subgroup_size = sub_ctrl.minSubgroupSize;
    out_info->max_subgroup_size = sub_ctrl.maxSubgroupSize;
    out_info->subgroup_supported_stages = (uint32_t)sub.supportedStages;
    out_info->subgroup_supported_ops = (uint32_t)sub.supportedOperations;
    out_info->required_subgroup_size_stages = (uint32_t)sub_ctrl.requiredSubgroupSizeStages;
    out_info->max_compute_subgroups = sub_ctrl.maxComputeWorkgroupSubgroups;
    out_info->min_uniform_buffer_offset_alignment = p->limits.minUniformBufferOffsetAlignment;
    out_info->min_storage_buffer_offset_alignment = p->limits.minStorageBufferOffsetAlignment;
    out_info->max_memory_allocation_size = m3.maxMemoryAllocationSize;
    out_info->max_buffer_size = m4.maxBufferSize;

    uuid_to_u64s(idp.deviceUUID, &out_info->device_uuid_lo, &out_info->device_uuid_hi);
    uuid_to_u64s(idp.driverUUID, &out_info->driver_uuid_lo, &out_info->driver_uuid_hi);
    uuid_to_u64s(p->pipelineCacheUUID, &out_info->pipeline_cache_uuid_lo, &out_info->pipeline_cache_uuid_hi);

    if (out_name_len) {
        *out_name_len = copy_cstr_to_buf(p->deviceName, name_buf, name_cap);
    }
    if (out_driver_info_len) {
        *out_driver_info_len = copy_cstr_to_buf(drv.driverInfo, driver_info_buf, driver_info_cap);
    }
    return (int32_t)VK_SUCCESS;
}

int32_t zvkr_probe_features(
    uint64_t instance_raw,
    uint64_t physical_raw,
    ZvkrFeatureProbe *out_feat
) {
    if (physical_raw == 0 || !out_feat) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    memset(out_feat, 0, sizeof(*out_feat));
    VkInstance inst = (VkInstance)(uintptr_t)instance_raw;
    VkPhysicalDevice phys = (VkPhysicalDevice)(uintptr_t)physical_raw;

    uint32_t ext_count = 0;
    vkEnumerateDeviceExtensionProperties(phys, NULL, &ext_count, NULL);
    VkExtensionProperties *exts = NULL;
    if (ext_count > 0) {
        exts = (VkExtensionProperties *)calloc(ext_count, sizeof(VkExtensionProperties));
        if (exts) {
            vkEnumerateDeviceExtensionProperties(phys, NULL, &ext_count, exts);
        } else {
            ext_count = 0;
        }
    }

    int has_swapchain = has_ext_in_list(exts, ext_count, VK_KHR_SWAPCHAIN_EXTENSION_NAME);
    int has_m5 = has_ext_in_list(exts, ext_count, VK_KHR_MAINTENANCE_5_EXTENSION_NAME);
    int has_m8 = has_ext_in_list(exts, ext_count, VK_KHR_MAINTENANCE_8_EXTENSION_NAME);
    int has_m10 = has_ext_in_list(exts, ext_count, "VK_KHR_maintenance10");
    int has_coop = has_ext_in_list(exts, ext_count, VK_KHR_COOPERATIVE_MATRIX_EXTENSION_NAME);
    int has_dheap = has_ext_in_list(exts, ext_count, VK_EXT_DESCRIPTOR_HEAP_EXTENSION_NAME);
    int has_fault_khr = has_ext_in_list(exts, ext_count, VK_KHR_DEVICE_FAULT_EXTENSION_NAME);
    int has_fault_ext = has_ext_in_list(exts, ext_count, VK_EXT_DEVICE_FAULT_EXTENSION_NAME);
    int has_fsr = has_ext_in_list(exts, ext_count, VK_KHR_FRAGMENT_SHADING_RATE_EXTENSION_NAME);
    int has_eds2 = has_ext_in_list(exts, ext_count, VK_EXT_EXTENDED_DYNAMIC_STATE_2_EXTENSION_NAME);
    int has_eds3 = has_ext_in_list(exts, ext_count, VK_EXT_EXTENDED_DYNAMIC_STATE_3_EXTENSION_NAME);
    int has_fma = has_ext_in_list(exts, ext_count, VK_KHR_SHADER_FMA_EXTENSION_NAME);
    int has_mesh = has_ext_in_list(exts, ext_count, VK_EXT_MESH_SHADER_EXTENSION_NAME);
    int has_prov = has_ext_in_list(exts, ext_count, VK_EXT_PROVOKING_VERTEX_EXTENSION_NAME);
    int has_clip = has_ext_in_list(exts, ext_count, VK_EXT_DEPTH_CLIP_CONTROL_EXTENSION_NAME);
    int has_rob2 = has_ext_in_list(exts, ext_count, VK_EXT_ROBUSTNESS_2_EXTENSION_NAME);
    int has_idx8 = has_ext_in_list(exts, ext_count, VK_EXT_INDEX_TYPE_UINT8_EXTENSION_NAME) ||
                   has_ext_in_list(exts, ext_count, "VK_KHR_index_type_uint8");
    int has_cal = has_ext_in_list(exts, ext_count, VK_KHR_CALIBRATED_TIMESTAMPS_EXTENSION_NAME) ||
                  has_ext_in_list(exts, ext_count, VK_EXT_CALIBRATED_TIMESTAMPS_EXTENSION_NAME);
    int has_budget = has_ext_in_list(exts, ext_count, VK_EXT_MEMORY_BUDGET_EXTENSION_NAME);
    int has_gpl = has_ext_in_list(exts, ext_count, VK_KHR_PIPELINE_LIBRARY_EXTENSION_NAME) &&
                  has_ext_in_list(exts, ext_count, VK_EXT_GRAPHICS_PIPELINE_LIBRARY_EXTENSION_NAME);
    int has_vids = has_ext_in_list(exts, ext_count, VK_EXT_VERTEX_INPUT_DYNAMIC_STATE_EXTENSION_NAME);
    int has_lr = has_ext_in_list(exts, ext_count, VK_KHR_DYNAMIC_RENDERING_LOCAL_READ_EXTENSION_NAME);
    int has_drm = has_ext_in_list(exts, ext_count, VK_EXT_PHYSICAL_DEVICE_DRM_EXTENSION_NAME);
    free(exts);

    VkPhysicalDeviceVulkan11Features f11 = {0};
    f11.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES;
    VkPhysicalDeviceVulkan12Features f12 = {0};
    f12.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES;
    VkPhysicalDeviceVulkan13Features f13 = {0};
    f13.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES;

    VkPhysicalDeviceMaintenance5FeaturesKHR fm5 = {0};
    fm5.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_5_FEATURES_KHR;
    VkPhysicalDeviceMaintenance8FeaturesKHR fm8 = {0};
    fm8.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_8_FEATURES_KHR;
    VkPhysicalDeviceCooperativeMatrixFeaturesKHR fcoop = {0};
    fcoop.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_COOPERATIVE_MATRIX_FEATURES_KHR;
    VkPhysicalDeviceDescriptorHeapFeaturesEXT fdheap = {0};
    fdheap.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DESCRIPTOR_HEAP_FEATURES_EXT;
    VkPhysicalDeviceFaultFeaturesKHR ffault_khr = {0};
    ffault_khr.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FAULT_FEATURES_KHR;
    VkPhysicalDeviceFaultFeaturesEXT ffault_ext = {0};
    ffault_ext.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FAULT_FEATURES_EXT;
    VkPhysicalDeviceFragmentShadingRateFeaturesKHR ffsr = {0};
    ffsr.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FRAGMENT_SHADING_RATE_FEATURES_KHR;
    VkPhysicalDeviceExtendedDynamicState2FeaturesEXT feds2 = {0};
    feds2.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_2_FEATURES_EXT;
    VkPhysicalDeviceExtendedDynamicState3FeaturesEXT feds3 = {0};
    feds3.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_3_FEATURES_EXT;
    VkPhysicalDeviceShaderFmaFeaturesKHR ffma = {0};
    ffma.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SHADER_FMA_FEATURES_KHR;
    VkPhysicalDeviceMeshShaderFeaturesEXT fmesh = {0};
    fmesh.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MESH_SHADER_FEATURES_EXT;
    VkPhysicalDeviceProvokingVertexFeaturesEXT fprov = {0};
    fprov.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROVOKING_VERTEX_FEATURES_EXT;
    VkPhysicalDeviceDepthClipControlFeaturesEXT fclip = {0};
    fclip.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DEPTH_CLIP_CONTROL_FEATURES_EXT;
    VkPhysicalDeviceRobustness2FeaturesEXT frob2 = {0};
    frob2.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ROBUSTNESS_2_FEATURES_EXT;
    VkPhysicalDeviceIndexTypeUint8FeaturesEXT fidx8 = {0};
    fidx8.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_INDEX_TYPE_UINT8_FEATURES_EXT;
    VkPhysicalDeviceGraphicsPipelineLibraryFeaturesEXT fgpl = {0};
    fgpl.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_GRAPHICS_PIPELINE_LIBRARY_FEATURES_EXT;
    VkPhysicalDeviceVertexInputDynamicStateFeaturesEXT fvids = {0};
    fvids.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VERTEX_INPUT_DYNAMIC_STATE_FEATURES_EXT;
    VkPhysicalDeviceDynamicRenderingLocalReadFeaturesKHR flr = {0};
    flr.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DYNAMIC_RENDERING_LOCAL_READ_FEATURES_KHR;

    VkPhysicalDeviceFeatures2 f2 = {0};
    f2.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2;

    void **tail = &f2.pNext;
#define CHAIN_NEXT(node) do { *tail = &(node); tail = &(node).pNext; } while (0)
    CHAIN_NEXT(f11);
    CHAIN_NEXT(f12);
    CHAIN_NEXT(f13);
    if (has_m5) CHAIN_NEXT(fm5);
    if (has_m8) CHAIN_NEXT(fm8);
    if (has_coop) CHAIN_NEXT(fcoop);
    if (has_dheap) CHAIN_NEXT(fdheap);
    if (has_fault_khr) CHAIN_NEXT(ffault_khr);
    if (has_fault_ext) CHAIN_NEXT(ffault_ext);
    if (has_fsr) CHAIN_NEXT(ffsr);
    if (has_eds2) CHAIN_NEXT(feds2);
    if (has_eds3) CHAIN_NEXT(feds3);
    if (has_fma) CHAIN_NEXT(ffma);
    if (has_mesh) CHAIN_NEXT(fmesh);
    if (has_prov) CHAIN_NEXT(fprov);
    if (has_clip) CHAIN_NEXT(fclip);
    if (has_rob2) CHAIN_NEXT(frob2);
    if (has_idx8) CHAIN_NEXT(fidx8);
    if (has_gpl) CHAIN_NEXT(fgpl);
    if (has_vids) CHAIN_NEXT(fvids);
    if (has_lr) CHAIN_NEXT(flr);
#undef CHAIN_NEXT

    vkGetPhysicalDeviceFeatures2(phys, &f2);

    /* Float controls from Vulkan 1.2 properties */
    VkPhysicalDeviceVulkan12Properties p12 = {0};
    p12.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_PROPERTIES;
    VkPhysicalDeviceProperties2 p2 = {0};
    p2.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2;
    p2.pNext = &p12;
    vkGetPhysicalDeviceProperties2(phys, &p2);

    int preserved_f16 = (f12.shaderFloat16 != 0) &&
        (p12.shaderDenormPreserveFloat16 != 0) &&
        (p12.shaderRoundingModeRTEFloat16 != 0) &&
        (p12.denormBehaviorIndependence != VK_SHADER_FLOAT_CONTROLS_INDEPENDENCE_NONE) &&
        (p12.roundingModeIndependence != VK_SHADER_FLOAT_CONTROLS_INDEPENDENCE_NONE);
    int denorm_flush_32 = (p12.shaderDenormFlushToZeroFloat32 != 0) &&
        (p12.denormBehaviorIndependence == VK_SHADER_FLOAT_CONTROLS_INDEPENDENCE_32_BIT_ONLY ||
         p12.denormBehaviorIndependence == VK_SHADER_FLOAT_CONTROLS_INDEPENDENCE_ALL);

    /* Cooperative matrix 16x16x16 F16 subgroup check */
    uint32_t coop_tile_ok = 0;
    if (has_coop && fcoop.cooperativeMatrix && inst != VK_NULL_HANDLE) {
        PFN_vkGetPhysicalDeviceCooperativeMatrixPropertiesKHR fn =
            (PFN_vkGetPhysicalDeviceCooperativeMatrixPropertiesKHR)
            vkGetInstanceProcAddr(inst, "vkGetPhysicalDeviceCooperativeMatrixPropertiesKHR");
        if (fn) {
            uint32_t n = 0;
            if (fn(phys, &n, NULL) == VK_SUCCESS && n > 0) {
                VkCooperativeMatrixPropertiesKHR *tiles =
                    (VkCooperativeMatrixPropertiesKHR *)calloc(n, sizeof(VkCooperativeMatrixPropertiesKHR));
                if (tiles) {
                    for (uint32_t i = 0; i < n; i++) {
                        tiles[i].sType = VK_STRUCTURE_TYPE_COOPERATIVE_MATRIX_PROPERTIES_KHR;
                    }
                    if (fn(phys, &n, tiles) == VK_SUCCESS) {
                        for (uint32_t i = 0; i < n; i++) {
                            if (tiles[i].scope == VK_SCOPE_SUBGROUP_KHR &&
                                tiles[i].MSize == 16 && tiles[i].NSize == 16 && tiles[i].KSize == 16 &&
                                tiles[i].AType == VK_COMPONENT_TYPE_FLOAT16_KHR &&
                                tiles[i].BType == VK_COMPONENT_TYPE_FLOAT16_KHR &&
                                tiles[i].CType == VK_COMPONENT_TYPE_FLOAT16_KHR &&
                                tiles[i].ResultType == VK_COMPONENT_TYPE_FLOAT16_KHR &&
                                tiles[i].saturatingAccumulation == VK_FALSE) {
                                coop_tile_ok = 1;
                                break;
                            }
                        }
                    }
                    free(tiles);
                }
            }
        }
    }

    uint32_t eds3_bits = 0;
    if (has_eds3) {
        if (feds3.extendedDynamicState3DepthClampEnable) eds3_bits |= (1u << 0);
        if (feds3.extendedDynamicState3PolygonMode) eds3_bits |= (1u << 1);
        if (feds3.extendedDynamicState3RasterizationSamples) eds3_bits |= (1u << 2);
        if (feds3.extendedDynamicState3SampleMask) eds3_bits |= (1u << 3);
        if (feds3.extendedDynamicState3AlphaToCoverageEnable) eds3_bits |= (1u << 4);
        if (feds3.extendedDynamicState3AlphaToOneEnable) eds3_bits |= (1u << 5);
        if (feds3.extendedDynamicState3LogicOpEnable) eds3_bits |= (1u << 6);
        if (feds3.extendedDynamicState3ColorBlendEnable) eds3_bits |= (1u << 7);
        if (feds3.extendedDynamicState3ColorBlendEquation) eds3_bits |= (1u << 8);
        if (feds3.extendedDynamicState3ColorWriteMask) eds3_bits |= (1u << 9);
        if (feds3.extendedDynamicState3DepthClipEnable) eds3_bits |= (1u << 10);
        if (feds3.extendedDynamicState3ProvokingVertexMode) eds3_bits |= (1u << 11);
        if (feds3.extendedDynamicState3DepthClipNegativeOneToOne) eds3_bits |= (1u << 12);
    }

    out_feat->maintenance8 = (has_m8 && fm8.maintenance8) ? 1u : 0u;
    out_feat->maintenance5 = (has_m5 && fm5.maintenance5) ? 1u : 0u;
    out_feat->maintenance10 = has_m10 ? 1u : 0u;
    out_feat->cooperative_matrix = (has_coop && fcoop.cooperativeMatrix) ? 1u : 0u;
    out_feat->cooperative_matrix_f16_16x16x16 = coop_tile_ok;
    out_feat->descriptor_heap = (has_dheap && fdheap.descriptorHeap) ? 1u : 0u;
    out_feat->device_fault_khr = (has_fault_khr && ffault_khr.deviceFault) ? 1u : 0u;
    out_feat->device_fault_ext = (has_fault_ext && ffault_ext.deviceFault) ? 1u : 0u;
    out_feat->device_fault_report_masked = (has_fault_khr && ffault_khr.deviceFaultReportMasked) ? 1u : 0u;
    out_feat->device_fault_lost_on_masked = (has_fault_khr && ffault_khr.deviceFaultDeviceLostOnMasked) ? 1u : 0u;
    out_feat->shading_rate_pipeline = (has_fsr && ffsr.pipelineFragmentShadingRate) ? 1u : 0u;
    out_feat->shading_rate_primitive = (has_fsr && ffsr.primitiveFragmentShadingRate) ? 1u : 0u;
    out_feat->shading_rate_attachment = (has_fsr && ffsr.attachmentFragmentShadingRate) ? 1u : 0u;
    out_feat->buffer_device_address = f12.bufferDeviceAddress ? 1u : 0u;
    out_feat->timeline_semaphore = f12.timelineSemaphore ? 1u : 0u;
    out_feat->dynamic_rendering = f13.dynamicRendering ? 1u : 0u;
    out_feat->dynamic_rendering_local_read = (has_lr && flr.dynamicRenderingLocalRead) ? 1u : 0u;
    out_feat->extended_dynamic_state2 = (has_eds2 && feds2.extendedDynamicState2) ? 1u : 0u;
    out_feat->extended_dynamic_state2_logic_op = (has_eds2 && feds2.extendedDynamicState2LogicOp) ? 1u : 0u;
    out_feat->extended_dynamic_state3_bits = eds3_bits;
    out_feat->shader_fma_float16 = (has_fma && ffma.shaderFmaFloat16) ? 1u : 0u;
    out_feat->shader_fma_float32 = (has_fma && ffma.shaderFmaFloat32) ? 1u : 0u;
    out_feat->shader_float16 = f12.shaderFloat16 ? 1u : 0u;
    out_feat->shader_int8 = f12.shaderInt8 ? 1u : 0u;
    out_feat->storage_buffer8 = f12.storageBuffer8BitAccess ? 1u : 0u;
    out_feat->storage_buffer16 = f11.storageBuffer16BitAccess ? 1u : 0u;
    out_feat->preserved_float16 = preserved_f16 ? 1u : 0u;
    out_feat->denorm_flush_32 = denorm_flush_32 ? 1u : 0u;
    out_feat->shader_int64 = f2.features.shaderInt64 ? 1u : 0u;
    out_feat->mesh_shader = (has_mesh && fmesh.meshShader) ? 1u : 0u;
    out_feat->task_shader = (has_mesh && fmesh.taskShader) ? 1u : 0u;
    out_feat->provoking_vertex_last = (has_prov && fprov.provokingVertexLast) ? 1u : 0u;
    out_feat->depth_clip_control = (has_clip && fclip.depthClipControl) ? 1u : 0u;
    out_feat->null_descriptor = (has_rob2 && frob2.nullDescriptor) ? 1u : 0u;
    out_feat->index_type_uint8 = (has_idx8 && fidx8.indexTypeUint8) ? 1u : 0u;
    out_feat->calibrated_timestamps = has_cal ? 1u : 0u;
    out_feat->memory_budget = has_budget ? 1u : 0u;
    out_feat->graphics_pipeline_library = (has_gpl && fgpl.graphicsPipelineLibrary) ? 1u : 0u;
    out_feat->vertex_input_dynamic_state = (has_vids && fvids.vertexInputDynamicState) ? 1u : 0u;
    out_feat->vulkan_memory_model = (f12.vulkanMemoryModel && f12.vulkanMemoryModelDeviceScope) ? 1u : 0u;
    out_feat->pipeline_creation_cache_control = f13.pipelineCreationCacheControl ? 1u : 0u;
    out_feat->swapchain = has_swapchain ? 1u : 0u;
    out_feat->physical_device_drm = has_drm ? 1u : 0u;
    return (int32_t)VK_SUCCESS;
}

uint32_t zvkr_probe_queue_families(
    uint64_t physical_raw,
    ZvkrQueueFamilyInfo *out_families,
    uint64_t max_families
) {
    if (physical_raw == 0 || !out_families || max_families == 0) return 0;
    VkPhysicalDevice phys = (VkPhysicalDevice)(uintptr_t)physical_raw;
    uint32_t count = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(phys, &count, NULL);
    if (count == 0) return 0;
    VkQueueFamilyProperties *props = (VkQueueFamilyProperties *)calloc(count, sizeof(VkQueueFamilyProperties));
    if (!props) return 0;
    vkGetPhysicalDeviceQueueFamilyProperties(phys, &count, props);
    uint32_t n = count;
    if ((uint64_t)n > max_families) n = (uint32_t)max_families;
    for (uint32_t i = 0; i < n; i++) {
        out_families[i].index = i;
        out_families[i].queue_flags = (uint32_t)props[i].queueFlags;
        out_families[i].queue_count = props[i].queueCount;
        out_families[i].timestamp_valid_bits = props[i].timestampValidBits;
    }
    free(props);
    return n;
}

void zvkr_probe_memory_props(uint64_t physical_raw, ZvkrMemoryProps *out_props) {
    if (!out_props) return;
    memset(out_props, 0, sizeof(*out_props));
    if (physical_raw == 0) return;
    VkPhysicalDevice phys = (VkPhysicalDevice)(uintptr_t)physical_raw;
    VkPhysicalDeviceMemoryProperties mp = {0};
    vkGetPhysicalDeviceMemoryProperties(phys, &mp);
    uint32_t tc = mp.memoryTypeCount > 32 ? 32 : mp.memoryTypeCount;
    uint32_t hc = mp.memoryHeapCount > 16 ? 16 : mp.memoryHeapCount;
    out_props->memory_type_count = tc;
    out_props->memory_heap_count = hc;
    for (uint32_t i = 0; i < tc; i++) {
        out_props->types[i].property_flags = (uint32_t)mp.memoryTypes[i].propertyFlags;
        out_props->types[i].heap_index = mp.memoryTypes[i].heapIndex;
    }
    for (uint32_t i = 0; i < hc; i++) {
        out_props->heaps[i].size = mp.memoryHeaps[i].size;
        out_props->heaps[i].flags = (uint32_t)mp.memoryHeaps[i].flags;
    }
}

void zvkr_probe_descriptor_heap_props(uint64_t physical_raw, ZvkrDescriptorHeapProps *out_props) {
    if (!out_props) return;
    memset(out_props, 0, sizeof(*out_props));
    if (physical_raw == 0) return;
    VkPhysicalDevice phys = (VkPhysicalDevice)(uintptr_t)physical_raw;
    VkPhysicalDeviceDescriptorHeapPropertiesEXT dh = {0};
    dh.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DESCRIPTOR_HEAP_PROPERTIES_EXT;
    VkPhysicalDeviceProperties2 p2 = {0};
    p2.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2;
    p2.pNext = &dh;
    vkGetPhysicalDeviceProperties2(phys, &p2);
    out_props->sampler_alignment = dh.samplerHeapAlignment;
    out_props->resource_alignment = dh.resourceHeapAlignment;
    out_props->max_sampler_size = dh.maxSamplerHeapSize;
    out_props->max_resource_size = dh.maxResourceHeapSize;
    out_props->sampler_reserved = dh.minSamplerHeapReservedRange;
    out_props->resource_reserved = dh.minResourceHeapReservedRange;
    out_props->sampler_size = dh.samplerDescriptorSize;
    out_props->image_size = dh.imageDescriptorSize;
    out_props->buffer_size = dh.bufferDescriptorSize;
    out_props->sampler_descriptor_alignment = dh.samplerDescriptorAlignment;
    out_props->image_descriptor_alignment = dh.imageDescriptorAlignment;
    out_props->buffer_descriptor_alignment = dh.bufferDescriptorAlignment;
    out_props->max_push_data = dh.maxPushDataSize;
    out_props->max_embedded_samplers = dh.maxDescriptorHeapEmbeddedSamplers;
    out_props->sparse = dh.sparseDescriptorHeaps ? 1u : 0u;
}

void zvkr_probe_shading_rate(uint64_t instance_raw, uint64_t physical_raw, ZvkrShadingRateProps *out_props) {
    if (!out_props) return;
    memset(out_props, 0, sizeof(*out_props));
    if (physical_raw == 0) return;
    VkInstance inst = (VkInstance)(uintptr_t)instance_raw;
    VkPhysicalDevice phys = (VkPhysicalDevice)(uintptr_t)physical_raw;
    VkPhysicalDeviceFragmentShadingRatePropertiesKHR sr = {0};
    sr.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FRAGMENT_SHADING_RATE_PROPERTIES_KHR;
    VkPhysicalDeviceProperties2 p2 = {0};
    p2.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2;
    p2.pNext = &sr;
    vkGetPhysicalDeviceProperties2(phys, &p2);
    out_props->min_texel_width = sr.minFragmentShadingRateAttachmentTexelSize.width;
    out_props->min_texel_height = sr.minFragmentShadingRateAttachmentTexelSize.height;
    out_props->nontrivial_combiners = sr.fragmentShadingRateNonTrivialCombinerOps ? 1u : 0u;
    out_props->shader_sample_mask = sr.fragmentShadingRateWithShaderSampleMask ? 1u : 0u;
    if (inst != VK_NULL_HANDLE) {
        PFN_vkGetPhysicalDeviceFragmentShadingRatesKHR fn =
            (PFN_vkGetPhysicalDeviceFragmentShadingRatesKHR)
            vkGetInstanceProcAddr(inst, "vkGetPhysicalDeviceFragmentShadingRatesKHR");
        if (fn) {
            uint32_t count = 0;
            if (fn(phys, &count, NULL) == VK_SUCCESS && count > 0) {
                VkPhysicalDeviceFragmentShadingRateKHR *rates =
                    (VkPhysicalDeviceFragmentShadingRateKHR *)calloc(count, sizeof(VkPhysicalDeviceFragmentShadingRateKHR));
                if (rates) {
                    for (uint32_t i = 0; i < count; i++) {
                        rates[i].sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FRAGMENT_SHADING_RATE_KHR;
                    }
                    if (fn(phys, &count, rates) == VK_SUCCESS) {
                        uint32_t n = count > 16 ? 16 : count;
                        out_props->rate_count = n;
                        for (uint32_t i = 0; i < n; i++) {
                            out_props->rate_widths[i] = rates[i].fragmentSize.width;
                            out_props->rate_heights[i] = rates[i].fragmentSize.height;
                            out_props->rate_samples[i] = (uint32_t)rates[i].sampleCounts;
                        }
                    }
                    free(rates);
                }
            }
        }
    }
}

void zvkr_probe_drm_props(uint64_t physical_raw, ZvkrDrmProps *out_props) {
    if (!out_props) return;
    memset(out_props, 0, sizeof(*out_props));
    if (physical_raw == 0) return;
    VkPhysicalDevice phys = (VkPhysicalDevice)(uintptr_t)physical_raw;
    VkPhysicalDeviceDrmPropertiesEXT drm = {0};
    drm.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRM_PROPERTIES_EXT;
    VkPhysicalDeviceProperties2 p2 = {0};
    p2.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2;
    p2.pNext = &drm;
    vkGetPhysicalDeviceProperties2(phys, &p2);
    out_props->has_primary = drm.hasPrimary ? 1u : 0u;
    out_props->has_render = drm.hasRender ? 1u : 0u;
    out_props->primary_major = drm.primaryMajor;
    out_props->primary_minor = drm.primaryMinor;
    out_props->render_major = drm.renderMajor;
    out_props->render_minor = drm.renderMinor;
}

/* ============================================================================
 * Logical Device, Queues, Command Pools & Buffers
 * ============================================================================ */

int32_t zvkr_create_device(
    uint64_t physical_raw,
    const ZvkrDeviceCreateSpec *spec,
    uint64_t *out_device
) {
    if (physical_raw == 0 || !spec || !out_device) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    *out_device = 0;
    VkPhysicalDevice phys = (VkPhysicalDevice)(uintptr_t)physical_raw;

    float prios[2] = {1.0f, 1.0f};
    uint32_t gcount = spec->graphics_queue_count;
    if (gcount == 0) gcount = 1;
    if (gcount > 2) gcount = 2;

    VkDeviceQueueCreateInfo qinfos[2];
    memset(qinfos, 0, sizeof(qinfos));
    uint32_t qinfo_count = 1;
    qinfos[0].sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO;
    qinfos[0].queueFamilyIndex = spec->graphics_family;
    qinfos[0].queueCount = gcount;
    qinfos[0].pQueuePriorities = prios;

    if (spec->has_compute_family && spec->compute_family != spec->graphics_family) {
        qinfos[1].sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO;
        qinfos[1].queueFamilyIndex = spec->compute_family;
        qinfos[1].queueCount = 1;
        qinfos[1].pQueuePriorities = prios;
        qinfo_count = 2;
    }

    const char *exts[32];
    uint32_t ext_count = 0;
    if (spec->enable_swapchain) exts[ext_count++] = VK_KHR_SWAPCHAIN_EXTENSION_NAME;
    if (spec->enable_maintenance8) exts[ext_count++] = VK_KHR_MAINTENANCE_8_EXTENSION_NAME;
    if (spec->enable_descriptor_heap) {
        exts[ext_count++] = VK_EXT_DESCRIPTOR_HEAP_EXTENSION_NAME;
        exts[ext_count++] = VK_KHR_MAINTENANCE_5_EXTENSION_NAME;
    }
    if (spec->enable_device_fault_khr) exts[ext_count++] = VK_KHR_DEVICE_FAULT_EXTENSION_NAME;
    if (spec->enable_device_fault_ext && !spec->enable_device_fault_khr) {
        exts[ext_count++] = VK_EXT_DEVICE_FAULT_EXTENSION_NAME;
    }
    if (spec->enable_shading_rate) exts[ext_count++] = VK_KHR_FRAGMENT_SHADING_RATE_EXTENSION_NAME;
    if (spec->enable_extended_dynamic_state3) exts[ext_count++] = VK_EXT_EXTENDED_DYNAMIC_STATE_3_EXTENSION_NAME;
    if (spec->enable_shader_fma) exts[ext_count++] = VK_KHR_SHADER_FMA_EXTENSION_NAME;
    if (spec->enable_calibrated_timestamps) exts[ext_count++] = VK_KHR_CALIBRATED_TIMESTAMPS_EXTENSION_NAME;
    if (spec->enable_cooperative_matrix) exts[ext_count++] = VK_KHR_COOPERATIVE_MATRIX_EXTENSION_NAME;

    VkPhysicalDeviceVulkan12Features f12 = {0};
    f12.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES;
    f12.bufferDeviceAddress = spec->enable_bda ? VK_TRUE : VK_FALSE;
    f12.timelineSemaphore = spec->enable_timeline_semaphore ? VK_TRUE : VK_FALSE;
    f12.shaderFloat16 = spec->enable_float16_int8 ? VK_TRUE : VK_FALSE;
    f12.shaderInt8 = spec->enable_float16_int8 ? VK_TRUE : VK_FALSE;

    VkPhysicalDeviceVulkan13Features f13 = {0};
    f13.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES;
    f13.synchronization2 = VK_TRUE;
    f13.dynamicRendering = spec->enable_dynamic_rendering ? VK_TRUE : VK_FALSE;

    VkPhysicalDeviceMaintenance8FeaturesKHR fm8 = {0};
    fm8.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_8_FEATURES_KHR;
    fm8.maintenance8 = VK_TRUE;

    VkPhysicalDeviceMaintenance5FeaturesKHR fm5 = {0};
    fm5.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_5_FEATURES_KHR;
    fm5.maintenance5 = VK_TRUE;

    VkPhysicalDeviceDescriptorHeapFeaturesEXT fdheap = {0};
    fdheap.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DESCRIPTOR_HEAP_FEATURES_EXT;
    fdheap.descriptorHeap = VK_TRUE;

    VkPhysicalDeviceFaultFeaturesKHR ffault_khr = {0};
    ffault_khr.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FAULT_FEATURES_KHR;
    ffault_khr.deviceFault = VK_TRUE;

    VkPhysicalDeviceFaultFeaturesEXT ffault_ext = {0};
    ffault_ext.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FAULT_FEATURES_EXT;
    ffault_ext.deviceFault = VK_TRUE;

    VkPhysicalDeviceFeatures2 f2 = {0};
    f2.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2;
    void **tail = &f2.pNext;
#define CHAIN_NEXT(node) do { *tail = &(node); tail = &(node).pNext; } while (0)
    CHAIN_NEXT(f12);
    CHAIN_NEXT(f13);
    if (spec->enable_maintenance8) CHAIN_NEXT(fm8);
    if (spec->enable_descriptor_heap) {
        CHAIN_NEXT(fm5);
        CHAIN_NEXT(fdheap);
    }
    if (spec->enable_device_fault_khr) CHAIN_NEXT(ffault_khr);
    if (spec->enable_device_fault_ext && !spec->enable_device_fault_khr) CHAIN_NEXT(ffault_ext);
#undef CHAIN_NEXT

    VkDeviceCreateInfo dci = {0};
    dci.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO;
    dci.pNext = &f2;
    dci.queueCreateInfoCount = qinfo_count;
    dci.pQueueCreateInfos = qinfos;
    dci.enabledExtensionCount = ext_count;
    dci.ppEnabledExtensionNames = ext_count > 0 ? exts : NULL;

    VkDevice dev = VK_NULL_HANDLE;
    VkResult rc = vkCreateDevice(phys, &dci, NULL, &dev);
    if (rc == VK_SUCCESS) {
        *out_device = (uint64_t)(uintptr_t)dev;
    }
    return (int32_t)rc;
}

void zvkr_destroy_device(uint64_t device_raw) {
    if (device_raw != 0) {
        vkDestroyDevice((VkDevice)(uintptr_t)device_raw, NULL);
    }
}

uint64_t zvkr_get_device_queue(uint64_t device_raw, uint32_t family, uint32_t index) {
    if (device_raw == 0) return 0;
    VkQueue q = VK_NULL_HANDLE;
    vkGetDeviceQueue((VkDevice)(uintptr_t)device_raw, family, index, &q);
    return (uint64_t)(uintptr_t)q;
}

int32_t zvkr_device_wait_idle(uint64_t device_raw) {
    if (device_raw == 0) return (int32_t)VK_ERROR_DEVICE_LOST;
    return (int32_t)vkDeviceWaitIdle((VkDevice)(uintptr_t)device_raw);
}

int32_t zvkr_queue_wait_idle(uint64_t queue_raw) {
    if (queue_raw == 0) return (int32_t)VK_ERROR_DEVICE_LOST;
    return (int32_t)vkQueueWaitIdle((VkQueue)(uintptr_t)queue_raw);
}

int32_t zvkr_create_command_pool(uint64_t device_raw, uint32_t family, uint32_t flags, uint64_t *out_pool) {
    if (device_raw == 0 || !out_pool) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    *out_pool = 0;
    VkCommandPoolCreateInfo ci = {0};
    ci.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO;
    ci.queueFamilyIndex = family;
    ci.flags = flags;
    VkCommandPool pool = VK_NULL_HANDLE;
    VkResult rc = vkCreateCommandPool((VkDevice)(uintptr_t)device_raw, &ci, NULL, &pool);
    if (rc == VK_SUCCESS) *out_pool = (uint64_t)(uintptr_t)pool;
    return (int32_t)rc;
}

void zvkr_destroy_command_pool(uint64_t device_raw, uint64_t pool_raw) {
    if (device_raw != 0 && pool_raw != 0) {
        vkDestroyCommandPool((VkDevice)(uintptr_t)device_raw, (VkCommandPool)(uintptr_t)pool_raw, NULL);
    }
}

int32_t zvkr_reset_command_pool(uint64_t device_raw, uint64_t pool_raw, uint32_t flags) {
    if (device_raw == 0 || pool_raw == 0) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    return (int32_t)vkResetCommandPool((VkDevice)(uintptr_t)device_raw, (VkCommandPool)(uintptr_t)pool_raw, flags);
}

int32_t zvkr_allocate_command_buffers(
    uint64_t device_raw,
    uint64_t pool_raw,
    uint64_t *out_cmds,
    uint64_t count
) {
    if (device_raw == 0 || pool_raw == 0 || !out_cmds || count == 0) {
        return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    }
    VkCommandBufferAllocateInfo ai = {0};
    ai.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO;
    ai.commandPool = (VkCommandPool)(uintptr_t)pool_raw;
    ai.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
    ai.commandBufferCount = (uint32_t)count;
    VkCommandBuffer *bufs = (VkCommandBuffer *)calloc(count, sizeof(VkCommandBuffer));
    if (!bufs) return (int32_t)VK_ERROR_OUT_OF_HOST_MEMORY;
    VkResult rc = vkAllocateCommandBuffers((VkDevice)(uintptr_t)device_raw, &ai, bufs);
    if (rc == VK_SUCCESS) {
        for (uint64_t i = 0; i < count; i++) {
            out_cmds[i] = (uint64_t)(uintptr_t)bufs[i];
        }
    }
    free(bufs);
    return (int32_t)rc;
}

int32_t zvkr_begin_command_buffer(uint64_t cmd_raw, uint32_t flags) {
    if (cmd_raw == 0) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    VkCommandBufferBeginInfo bi = {0};
    bi.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO;
    bi.flags = flags;
    return (int32_t)vkBeginCommandBuffer((VkCommandBuffer)(uintptr_t)cmd_raw, &bi);
}

int32_t zvkr_end_command_buffer(uint64_t cmd_raw) {
    if (cmd_raw == 0) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    return (int32_t)vkEndCommandBuffer((VkCommandBuffer)(uintptr_t)cmd_raw);
}

int32_t zvkr_reset_command_buffer(uint64_t cmd_raw, uint32_t flags) {
    if (cmd_raw == 0) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    return (int32_t)vkResetCommandBuffer((VkCommandBuffer)(uintptr_t)cmd_raw, flags);
}

int32_t zvkr_queue_submit2_timeline(
    uint64_t queue_raw,
    uint64_t cmd_raw,
    uint64_t wait_sem_raw,
    uint64_t wait_val,
    uint64_t signal_sem_raw,
    uint64_t signal_val,
    uint64_t fence_raw
) {
    if (queue_raw == 0) return (int32_t)VK_ERROR_DEVICE_LOST;
    VkCommandBufferSubmitInfo cbsi = {0};
    cbsi.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_SUBMIT_INFO;
    cbsi.commandBuffer = (VkCommandBuffer)(uintptr_t)cmd_raw;

    VkSemaphoreSubmitInfo winfo = {0};
    winfo.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO;
    winfo.semaphore = (VkSemaphore)(uintptr_t)wait_sem_raw;
    winfo.value = wait_val;
    winfo.stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;

    VkSemaphoreSubmitInfo sinfo = {0};
    sinfo.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO;
    sinfo.semaphore = (VkSemaphore)(uintptr_t)signal_sem_raw;
    sinfo.value = signal_val;
    sinfo.stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;

    VkSubmitInfo2 si = {0};
    si.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO_2;
    si.waitSemaphoreInfoCount = wait_sem_raw != 0 ? 1u : 0u;
    si.pWaitSemaphoreInfos = wait_sem_raw != 0 ? &winfo : NULL;
    si.commandBufferInfoCount = cmd_raw != 0 ? 1u : 0u;
    si.pCommandBufferInfos = cmd_raw != 0 ? &cbsi : NULL;
    si.signalSemaphoreInfoCount = signal_sem_raw != 0 ? 1u : 0u;
    si.pSignalSemaphoreInfos = signal_sem_raw != 0 ? &sinfo : NULL;

    return (int32_t)vkQueueSubmit2((VkQueue)(uintptr_t)queue_raw, 1, &si, (VkFence)(uintptr_t)fence_raw);
}

int32_t zvkr_wait_timeline_semaphore(uint64_t device_raw, uint64_t sem_raw, uint64_t value, uint64_t timeout_ns) {
    if (device_raw == 0 || sem_raw == 0) return (int32_t)VK_ERROR_DEVICE_LOST;
    VkSemaphore sem = (VkSemaphore)(uintptr_t)sem_raw;
    VkSemaphoreWaitInfo wi = {0};
    wi.sType = VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO;
    wi.semaphoreCount = 1;
    wi.pSemaphores = &sem;
    wi.pValues = &value;
    return (int32_t)vkWaitSemaphores((VkDevice)(uintptr_t)device_raw, &wi, timeout_ns);
}

/* ============================================================================
 * Memory Mapping, Buffer Device Address, Image Memory/Views
 * ============================================================================ */

void zvkr_get_buffer_memory_reqs(uint64_t device_raw, uint64_t buffer_raw, ZvkrMemoryReqs *out_reqs) {
    if (!out_reqs) return;
    memset(out_reqs, 0, sizeof(*out_reqs));
    if (device_raw == 0 || buffer_raw == 0) return;
    VkMemoryRequirements mr = {0};
    vkGetBufferMemoryRequirements((VkDevice)(uintptr_t)device_raw, (VkBuffer)(uintptr_t)buffer_raw, &mr);
    out_reqs->size = mr.size;
    out_reqs->alignment = mr.alignment;
    out_reqs->memory_type_bits = mr.memoryTypeBits;
}

void zvkr_get_image_memory_reqs(uint64_t device_raw, uint64_t image_raw, ZvkrMemoryReqs *out_reqs) {
    if (!out_reqs) return;
    memset(out_reqs, 0, sizeof(*out_reqs));
    if (device_raw == 0 || image_raw == 0) return;
    VkMemoryRequirements mr = {0};
    vkGetImageMemoryRequirements((VkDevice)(uintptr_t)device_raw, (VkImage)(uintptr_t)image_raw, &mr);
    out_reqs->size = mr.size;
    out_reqs->alignment = mr.alignment;
    out_reqs->memory_type_bits = mr.memoryTypeBits;
}

int32_t zvkr_bind_image_memory(uint64_t device_raw, uint64_t image_raw, uint64_t mem_raw, uint64_t offset) {
    if (device_raw == 0 || image_raw == 0 || mem_raw == 0) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    return (int32_t)vkBindImageMemory(
        (VkDevice)(uintptr_t)device_raw,
        (VkImage)(uintptr_t)image_raw,
        (VkDeviceMemory)(uintptr_t)mem_raw,
        offset
    );
}

int32_t zvkr_map_memory(uint64_t device_raw, uint64_t mem_raw, uint64_t offset, uint64_t size, uint64_t *out_ptr) {
    if (!out_ptr) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    *out_ptr = 0;
    if (device_raw == 0 || mem_raw == 0) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    void *p = NULL;
    VkResult rc = vkMapMemory((VkDevice)(uintptr_t)device_raw, (VkDeviceMemory)(uintptr_t)mem_raw, offset, size, 0, &p);
    if (rc == VK_SUCCESS) *out_ptr = (uint64_t)(uintptr_t)p;
    return (int32_t)rc;
}

void zvkr_unmap_memory(uint64_t device_raw, uint64_t mem_raw) {
    if (device_raw != 0 && mem_raw != 0) {
        vkUnmapMemory((VkDevice)(uintptr_t)device_raw, (VkDeviceMemory)(uintptr_t)mem_raw);
    }
}

void zvkr_copy_to_mapped(uint64_t dst_ptr, uint64_t offset, const uint8_t *src, uint64_t len) {
    if (dst_ptr == 0 || !src || len == 0) return;
    memcpy((uint8_t *)(uintptr_t)dst_ptr + offset, src, (size_t)len);
}

void zvkr_copy_from_mapped(uint64_t src_ptr, uint64_t offset, uint8_t *dst, uint64_t len) {
    if (src_ptr == 0 || !dst || len == 0) return;
    memcpy(dst, (const uint8_t *)(uintptr_t)src_ptr + offset, (size_t)len);
}

uint64_t zvkr_get_buffer_device_address(uint64_t device_raw, uint64_t buffer_raw) {
    if (device_raw == 0 || buffer_raw == 0) return 0;
    VkBufferDeviceAddressInfo ai = {0};
    ai.sType = VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO;
    ai.buffer = (VkBuffer)(uintptr_t)buffer_raw;
    return (uint64_t)vkGetBufferDeviceAddress((VkDevice)(uintptr_t)device_raw, &ai);
}

int32_t zvkr_create_image_view_2d(
    uint64_t device_raw,
    uint64_t image_raw,
    uint32_t format,
    uint32_t aspect_mask,
    uint64_t *out_view
) {
    if (!out_view) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    *out_view = 0;
    if (device_raw == 0 || image_raw == 0) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    VkImageViewCreateInfo ci = {0};
    ci.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO;
    ci.image = (VkImage)(uintptr_t)image_raw;
    ci.viewType = VK_IMAGE_VIEW_TYPE_2D;
    ci.format = (VkFormat)format;
    ci.subresourceRange.aspectMask = aspect_mask;
    ci.subresourceRange.baseMipLevel = 0;
    ci.subresourceRange.levelCount = 1;
    ci.subresourceRange.baseArrayLayer = 0;
    ci.subresourceRange.layerCount = 1;
    VkImageView view = VK_NULL_HANDLE;
    VkResult rc = vkCreateImageView((VkDevice)(uintptr_t)device_raw, &ci, NULL, &view);
    if (rc == VK_SUCCESS) *out_view = (uint64_t)(uintptr_t)view;
    return (int32_t)rc;
}

void zvkr_destroy_image_view(uint64_t device_raw, uint64_t view_raw) {
    if (device_raw != 0 && view_raw != 0) {
        vkDestroyImageView((VkDevice)(uintptr_t)device_raw, (VkImageView)(uintptr_t)view_raw, NULL);
    }
}

/* ============================================================================
 * Surface & Swapchain
 * ============================================================================ */

void zvkr_destroy_surface(uint64_t instance_raw, uint64_t surface_raw) {
    if (instance_raw == 0 || surface_raw == 0) return;
    VkInstance inst = (VkInstance)(uintptr_t)instance_raw;
    PFN_vkDestroySurfaceKHR fn = (PFN_vkDestroySurfaceKHR)vkGetInstanceProcAddr(inst, "vkDestroySurfaceKHR");
    if (fn) fn(inst, (VkSurfaceKHR)(uintptr_t)surface_raw, NULL);
}

int32_t zvkr_surface_support(uint64_t instance_raw, uint64_t physical_raw, uint32_t family, uint64_t surface_raw, uint32_t *out_supported) {
    if (out_supported) *out_supported = 0;
    if (instance_raw == 0 || physical_raw == 0 || surface_raw == 0) return (int32_t)VK_ERROR_SURFACE_LOST_KHR;
    VkInstance inst = (VkInstance)(uintptr_t)instance_raw;
    PFN_vkGetPhysicalDeviceSurfaceSupportKHR fn =
        (PFN_vkGetPhysicalDeviceSurfaceSupportKHR)vkGetInstanceProcAddr(inst, "vkGetPhysicalDeviceSurfaceSupportKHR");
    if (!fn) return (int32_t)VK_ERROR_EXTENSION_NOT_PRESENT;
    VkBool32 sup = VK_FALSE;
    VkResult rc = fn((VkPhysicalDevice)(uintptr_t)physical_raw, family, (VkSurfaceKHR)(uintptr_t)surface_raw, &sup);
    if (out_supported) *out_supported = sup ? 1u : 0u;
    return (int32_t)rc;
}

int32_t zvkr_surface_caps(uint64_t instance_raw, uint64_t physical_raw, uint64_t surface_raw, ZvkrSurfaceCaps *out_caps) {
    if (!out_caps) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    memset(out_caps, 0, sizeof(*out_caps));
    if (instance_raw == 0 || physical_raw == 0 || surface_raw == 0) return (int32_t)VK_ERROR_SURFACE_LOST_KHR;
    VkInstance inst = (VkInstance)(uintptr_t)instance_raw;
    PFN_vkGetPhysicalDeviceSurfaceCapabilitiesKHR fn =
        (PFN_vkGetPhysicalDeviceSurfaceCapabilitiesKHR)vkGetInstanceProcAddr(inst, "vkGetPhysicalDeviceSurfaceCapabilitiesKHR");
    if (!fn) return (int32_t)VK_ERROR_EXTENSION_NOT_PRESENT;
    VkSurfaceCapabilitiesKHR c = {0};
    VkResult rc = fn((VkPhysicalDevice)(uintptr_t)physical_raw, (VkSurfaceKHR)(uintptr_t)surface_raw, &c);
    if (rc == VK_SUCCESS) {
        out_caps->min_image_count = c.minImageCount;
        out_caps->max_image_count = c.maxImageCount;
        out_caps->current_width = c.currentExtent.width;
        out_caps->current_height = c.currentExtent.height;
        out_caps->min_width = c.minImageExtent.width;
        out_caps->min_height = c.minImageExtent.height;
        out_caps->max_width = c.maxImageExtent.width;
        out_caps->max_height = c.maxImageExtent.height;
        out_caps->current_transform = (uint32_t)c.currentTransform;
        out_caps->supported_composite_alpha = (uint32_t)c.supportedCompositeAlpha;
        out_caps->supported_usage_flags = (uint32_t)c.supportedUsageFlags;
    }
    return (int32_t)rc;
}

int32_t zvkr_surface_formats(
    uint64_t instance_raw,
    uint64_t physical_raw,
    uint64_t surface_raw,
    ZvkrSurfaceFormat *out_formats,
    uint64_t max_formats,
    uint32_t *out_count
) {
    if (out_count) *out_count = 0;
    if (instance_raw == 0 || physical_raw == 0 || surface_raw == 0) return (int32_t)VK_ERROR_SURFACE_LOST_KHR;
    VkInstance inst = (VkInstance)(uintptr_t)instance_raw;
    PFN_vkGetPhysicalDeviceSurfaceFormatsKHR fn =
        (PFN_vkGetPhysicalDeviceSurfaceFormatsKHR)vkGetInstanceProcAddr(inst, "vkGetPhysicalDeviceSurfaceFormatsKHR");
    if (!fn) return (int32_t)VK_ERROR_EXTENSION_NOT_PRESENT;
    uint32_t count = 0;
    VkResult rc = fn((VkPhysicalDevice)(uintptr_t)physical_raw, (VkSurfaceKHR)(uintptr_t)surface_raw, &count, NULL);
    if (rc != VK_SUCCESS || count == 0) return (int32_t)rc;
    VkSurfaceFormatKHR *fmts = (VkSurfaceFormatKHR *)calloc(count, sizeof(VkSurfaceFormatKHR));
    if (!fmts) return (int32_t)VK_ERROR_OUT_OF_HOST_MEMORY;
    rc = fn((VkPhysicalDevice)(uintptr_t)physical_raw, (VkSurfaceKHR)(uintptr_t)surface_raw, &count, fmts);
    if (rc == VK_SUCCESS || rc == VK_INCOMPLETE) {
        uint32_t n = (uint64_t)count > max_formats ? (uint32_t)max_formats : count;
        for (uint32_t i = 0; i < n; i++) {
            out_formats[i].format = (uint32_t)fmts[i].format;
            out_formats[i].color_space = (uint32_t)fmts[i].colorSpace;
        }
        if (out_count) *out_count = n;
    }
    free(fmts);
    return (int32_t)rc;
}

int32_t zvkr_surface_present_modes(
    uint64_t instance_raw,
    uint64_t physical_raw,
    uint64_t surface_raw,
    uint32_t *out_modes,
    uint64_t max_modes,
    uint32_t *out_count
) {
    if (out_count) *out_count = 0;
    if (instance_raw == 0 || physical_raw == 0 || surface_raw == 0) return (int32_t)VK_ERROR_SURFACE_LOST_KHR;
    VkInstance inst = (VkInstance)(uintptr_t)instance_raw;
    PFN_vkGetPhysicalDeviceSurfacePresentModesKHR fn =
        (PFN_vkGetPhysicalDeviceSurfacePresentModesKHR)vkGetInstanceProcAddr(inst, "vkGetPhysicalDeviceSurfacePresentModesKHR");
    if (!fn) return (int32_t)VK_ERROR_EXTENSION_NOT_PRESENT;
    uint32_t count = 0;
    VkResult rc = fn((VkPhysicalDevice)(uintptr_t)physical_raw, (VkSurfaceKHR)(uintptr_t)surface_raw, &count, NULL);
    if (rc != VK_SUCCESS || count == 0) return (int32_t)rc;
    VkPresentModeKHR *modes = (VkPresentModeKHR *)calloc(count, sizeof(VkPresentModeKHR));
    if (!modes) return (int32_t)VK_ERROR_OUT_OF_HOST_MEMORY;
    rc = fn((VkPhysicalDevice)(uintptr_t)physical_raw, (VkSurfaceKHR)(uintptr_t)surface_raw, &count, modes);
    if (rc == VK_SUCCESS || rc == VK_INCOMPLETE) {
        uint32_t n = (uint64_t)count > max_modes ? (uint32_t)max_modes : count;
        for (uint32_t i = 0; i < n; i++) {
            out_modes[i] = (uint32_t)modes[i];
        }
        if (out_count) *out_count = n;
    }
    free(modes);
    return (int32_t)rc;
}

int32_t zvkr_create_swapchain(
    uint64_t device_raw,
    uint64_t surface_raw,
    uint32_t min_image_count,
    uint32_t format,
    uint32_t color_space,
    uint32_t width,
    uint32_t height,
    uint32_t usage,
    uint32_t pre_transform,
    uint32_t composite_alpha,
    uint32_t present_mode,
    uint64_t old_swapchain_raw,
    uint64_t *out_swapchain
) {
    if (!out_swapchain) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    *out_swapchain = 0;
    if (device_raw == 0 || surface_raw == 0) return (int32_t)VK_ERROR_SURFACE_LOST_KHR;
    VkDevice dev = (VkDevice)(uintptr_t)device_raw;
    PFN_vkCreateSwapchainKHR fn = (PFN_vkCreateSwapchainKHR)vkGetDeviceProcAddr(dev, "vkCreateSwapchainKHR");
    if (!fn) return (int32_t)VK_ERROR_EXTENSION_NOT_PRESENT;

    VkSwapchainCreateInfoKHR ci = {0};
    ci.sType = VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR;
    ci.surface = (VkSurfaceKHR)(uintptr_t)surface_raw;
    ci.minImageCount = min_image_count;
    ci.imageFormat = (VkFormat)format;
    ci.imageColorSpace = (VkColorSpaceKHR)color_space;
    ci.imageExtent.width = width;
    ci.imageExtent.height = height;
    ci.imageArrayLayers = 1;
    ci.imageUsage = usage;
    ci.imageSharingMode = VK_SHARING_MODE_EXCLUSIVE;
    ci.preTransform = (VkSurfaceTransformFlagBitsKHR)pre_transform;
    ci.compositeAlpha = (VkCompositeAlphaFlagBitsKHR)composite_alpha;
    ci.presentMode = (VkPresentModeKHR)present_mode;
    ci.clipped = VK_TRUE;
    ci.oldSwapchain = (VkSwapchainKHR)(uintptr_t)old_swapchain_raw;

    VkSwapchainKHR sc = VK_NULL_HANDLE;
    VkResult rc = fn(dev, &ci, NULL, &sc);
    if (rc == VK_SUCCESS) *out_swapchain = (uint64_t)(uintptr_t)sc;
    return (int32_t)rc;
}

void zvkr_destroy_swapchain(uint64_t device_raw, uint64_t swapchain_raw) {
    if (device_raw == 0 || swapchain_raw == 0) return;
    VkDevice dev = (VkDevice)(uintptr_t)device_raw;
    PFN_vkDestroySwapchainKHR fn = (PFN_vkDestroySwapchainKHR)vkGetDeviceProcAddr(dev, "vkDestroySwapchainKHR");
    if (fn) fn(dev, (VkSwapchainKHR)(uintptr_t)swapchain_raw, NULL);
}

int32_t zvkr_get_swapchain_images(
    uint64_t device_raw,
    uint64_t swapchain_raw,
    uint64_t *out_images,
    uint64_t max_images,
    uint32_t *out_count
) {
    if (out_count) *out_count = 0;
    if (device_raw == 0 || swapchain_raw == 0) return (int32_t)VK_ERROR_SURFACE_LOST_KHR;
    VkDevice dev = (VkDevice)(uintptr_t)device_raw;
    PFN_vkGetSwapchainImagesKHR fn = (PFN_vkGetSwapchainImagesKHR)vkGetDeviceProcAddr(dev, "vkGetSwapchainImagesKHR");
    if (!fn) return (int32_t)VK_ERROR_EXTENSION_NOT_PRESENT;
    uint32_t count = 0;
    VkResult rc = fn(dev, (VkSwapchainKHR)(uintptr_t)swapchain_raw, &count, NULL);
    if (rc != VK_SUCCESS || count == 0) return (int32_t)rc;
    VkImage *imgs = (VkImage *)calloc(count, sizeof(VkImage));
    if (!imgs) return (int32_t)VK_ERROR_OUT_OF_HOST_MEMORY;
    rc = fn(dev, (VkSwapchainKHR)(uintptr_t)swapchain_raw, &count, imgs);
    if (rc == VK_SUCCESS || rc == VK_INCOMPLETE) {
        uint32_t n = (uint64_t)count > max_images ? (uint32_t)max_images : count;
        for (uint32_t i = 0; i < n; i++) {
            out_images[i] = (uint64_t)(uintptr_t)imgs[i];
        }
        if (out_count) *out_count = n;
    }
    free(imgs);
    return (int32_t)rc;
}

int32_t zvkr_acquire_next_image(
    uint64_t device_raw,
    uint64_t swapchain_raw,
    uint64_t timeout_ns,
    uint64_t sem_raw,
    uint64_t fence_raw,
    uint32_t *out_index
) {
    if (out_index) *out_index = 0;
    if (device_raw == 0 || swapchain_raw == 0) return (int32_t)VK_ERROR_SURFACE_LOST_KHR;
    VkDevice dev = (VkDevice)(uintptr_t)device_raw;
    PFN_vkAcquireNextImageKHR fn = (PFN_vkAcquireNextImageKHR)vkGetDeviceProcAddr(dev, "vkAcquireNextImageKHR");
    if (!fn) return (int32_t)VK_ERROR_EXTENSION_NOT_PRESENT;
    uint32_t idx = 0;
    VkResult rc = fn(
        dev,
        (VkSwapchainKHR)(uintptr_t)swapchain_raw,
        timeout_ns,
        (VkSemaphore)(uintptr_t)sem_raw,
        (VkFence)(uintptr_t)fence_raw,
        &idx
    );
    if (out_index) *out_index = idx;
    return (int32_t)rc;
}

int32_t zvkr_queue_present(
    uint64_t device_raw,
    uint64_t queue_raw,
    uint64_t swapchain_raw,
    uint32_t image_index,
    uint64_t wait_sem_raw
) {
    if (device_raw == 0 || queue_raw == 0 || swapchain_raw == 0) return (int32_t)VK_ERROR_SURFACE_LOST_KHR;
    VkDevice dev = (VkDevice)(uintptr_t)device_raw;
    PFN_vkQueuePresentKHR fn = (PFN_vkQueuePresentKHR)vkGetDeviceProcAddr(dev, "vkQueuePresentKHR");
    if (!fn) return (int32_t)VK_ERROR_EXTENSION_NOT_PRESENT;
    VkSwapchainKHR sc = (VkSwapchainKHR)(uintptr_t)swapchain_raw;
    VkSemaphore sem = (VkSemaphore)(uintptr_t)wait_sem_raw;
    VkPresentInfoKHR pi = {0};
    pi.sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR;
    pi.waitSemaphoreCount = wait_sem_raw != 0 ? 1u : 0u;
    pi.pWaitSemaphores = wait_sem_raw != 0 ? &sem : NULL;
    pi.swapchainCount = 1;
    pi.pSwapchains = &sc;
    pi.pImageIndices = &image_index;
    return (int32_t)fn((VkQueue)(uintptr_t)queue_raw, &pi);
}

/* ============================================================================
 * Shader Modules & Pipeline Cache
 * ============================================================================ */

int32_t zvkr_create_shader_module(uint64_t device_raw, const uint32_t *words, uint64_t word_count, uint64_t *out_mod) {
    if (!out_mod) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    *out_mod = 0;
    if (device_raw == 0 || !words || word_count == 0) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    VkShaderModuleCreateInfo ci = {0};
    ci.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO;
    ci.codeSize = (size_t)(word_count * 4u);
    ci.pCode = words;
    VkShaderModule mod = VK_NULL_HANDLE;
    VkResult rc = vkCreateShaderModule((VkDevice)(uintptr_t)device_raw, &ci, NULL, &mod);
    if (rc == VK_SUCCESS) *out_mod = (uint64_t)(uintptr_t)mod;
    return (int32_t)rc;
}

void zvkr_destroy_shader_module(uint64_t device_raw, uint64_t mod_raw) {
    if (device_raw != 0 && mod_raw != 0) {
        vkDestroyShaderModule((VkDevice)(uintptr_t)device_raw, (VkShaderModule)(uintptr_t)mod_raw, NULL);
    }
}

int32_t zvkr_create_pipeline_cache(uint64_t device_raw, const uint8_t *initial_data, uint64_t initial_len, uint64_t *out_cache) {
    if (!out_cache) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    *out_cache = 0;
    if (device_raw == 0) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    VkPipelineCacheCreateInfo ci = {0};
    ci.sType = VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO;
    ci.initialDataSize = (size_t)initial_len;
    ci.pInitialData = initial_len > 0 ? initial_data : NULL;
    VkPipelineCache pc = VK_NULL_HANDLE;
    VkResult rc = vkCreatePipelineCache((VkDevice)(uintptr_t)device_raw, &ci, NULL, &pc);
    if (rc == VK_SUCCESS) *out_cache = (uint64_t)(uintptr_t)pc;
    return (int32_t)rc;
}

void zvkr_destroy_pipeline_cache(uint64_t device_raw, uint64_t cache_raw) {
    if (device_raw != 0 && cache_raw != 0) {
        vkDestroyPipelineCache((VkDevice)(uintptr_t)device_raw, (VkPipelineCache)(uintptr_t)cache_raw, NULL);
    }
}

int32_t zvkr_get_pipeline_cache_size(uint64_t device_raw, uint64_t cache_raw, uint64_t *out_size) {
    if (out_size) *out_size = 0;
    if (device_raw == 0 || cache_raw == 0) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    size_t sz = 0;
    VkResult rc = vkGetPipelineCacheData((VkDevice)(uintptr_t)device_raw, (VkPipelineCache)(uintptr_t)cache_raw, &sz, NULL);
    if (out_size) *out_size = (uint64_t)sz;
    return (int32_t)rc;
}

int32_t zvkr_get_pipeline_cache_data(uint64_t device_raw, uint64_t cache_raw, uint8_t *out_buf, uint64_t buf_cap, uint64_t *out_written) {
    if (out_written) *out_written = 0;
    if (device_raw == 0 || cache_raw == 0 || !out_buf) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    size_t sz = (size_t)buf_cap;
    VkResult rc = vkGetPipelineCacheData((VkDevice)(uintptr_t)device_raw, (VkPipelineCache)(uintptr_t)cache_raw, &sz, out_buf);
    if (out_written) *out_written = (uint64_t)sz;
    return (int32_t)rc;
}

int32_t zvkr_merge_pipeline_caches(uint64_t device_raw, uint64_t dst_cache, const uint64_t *src_caches, uint64_t src_count) {
    if (device_raw == 0 || dst_cache == 0 || !src_caches || src_count == 0) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    VkPipelineCache *srcs = (VkPipelineCache *)calloc(src_count, sizeof(VkPipelineCache));
    if (!srcs) return (int32_t)VK_ERROR_OUT_OF_HOST_MEMORY;
    for (uint64_t i = 0; i < src_count; i++) {
        srcs[i] = (VkPipelineCache)(uintptr_t)src_caches[i];
    }
    VkResult rc = vkMergePipelineCaches((VkDevice)(uintptr_t)device_raw, (VkPipelineCache)(uintptr_t)dst_cache, (uint32_t)src_count, srcs);
    free(srcs);
    return (int32_t)rc;
}

/* ============================================================================
 * Calibrated Timestamps (VK_KHR_calibrated_timestamps / EXT fallback)
 * ============================================================================ */

int32_t zvkr_get_calibrated_timestamp_device(uint64_t device_raw, ZvkrCalibratedSample *out_sample) {
    if (!out_sample) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    memset(out_sample, 0, sizeof(*out_sample));
    if (device_raw == 0) {
        out_sample->result = (int32_t)VK_ERROR_DEVICE_LOST;
        return out_sample->result;
    }
    VkDevice dev = (VkDevice)(uintptr_t)device_raw;
    PFN_vkGetCalibratedTimestampsKHR fn =
        (PFN_vkGetCalibratedTimestampsKHR)vkGetDeviceProcAddr(dev, "vkGetCalibratedTimestampsKHR");
    if (!fn) {
        fn = (PFN_vkGetCalibratedTimestampsKHR)vkGetDeviceProcAddr(dev, "vkGetCalibratedTimestampsEXT");
    }
    if (!fn) {
        out_sample->result = (int32_t)VK_ERROR_EXTENSION_NOT_PRESENT;
        return out_sample->result;
    }
    VkCalibratedTimestampInfoKHR info = {0};
    info.sType = VK_STRUCTURE_TYPE_CALIBRATED_TIMESTAMP_INFO_KHR;
    info.timeDomain = VK_TIME_DOMAIN_DEVICE_KHR;
    uint64_t ts = 0;
    uint64_t dev_ns = 0;
    VkResult rc = fn(dev, 1, &info, &ts, &dev_ns);
    out_sample->gpu_ticks = ts;
    out_sample->max_deviation_ns = dev_ns;
    out_sample->result = (int32_t)rc;
    return (int32_t)rc;
}

/* ============================================================================
 * Device Fault (VK_KHR_device_fault / VK_EXT_device_fault) & AMDGPU Reset IOCTL
 * ============================================================================ */

int32_t zvkr_query_device_fault_ext(uint64_t device_raw, ZvkrFaultReport *out_report, uint32_t *out_has_fault) {
    if (out_has_fault) *out_has_fault = 0;
    if (out_report) memset(out_report, 0, sizeof(*out_report));
    if (device_raw == 0) return (int32_t)VK_ERROR_DEVICE_LOST;
    VkDevice dev = (VkDevice)(uintptr_t)device_raw;

    PFN_vkGetDeviceFaultInfoEXT fn_ext =
        (PFN_vkGetDeviceFaultInfoEXT)vkGetDeviceProcAddr(dev, "vkGetDeviceFaultInfoEXT");
    if (!fn_ext) return (int32_t)VK_ERROR_EXTENSION_NOT_PRESENT;

    VkDeviceFaultCountsEXT counts = {0};
    counts.sType = VK_STRUCTURE_TYPE_DEVICE_FAULT_COUNTS_EXT;
    VkResult rc = fn_ext(dev, &counts, NULL);
    if (rc != VK_SUCCESS && rc != VK_INCOMPLETE) return (int32_t)rc;

    if (counts.addressInfoCount == 0 && counts.vendorInfoCount == 0 && counts.vendorBinarySize == 0) {
        return (int32_t)VK_SUCCESS;
    }

    VkDeviceFaultAddressInfoKHR addr = {0};
    VkDeviceFaultVendorInfoKHR vend = {0};
    VkDeviceFaultInfoEXT info = {0};
    info.sType = VK_STRUCTURE_TYPE_DEVICE_FAULT_INFO_EXT;
    counts.addressInfoCount = counts.addressInfoCount > 0 ? 1u : 0u;
    counts.vendorInfoCount = counts.vendorInfoCount > 0 ? 1u : 0u;
    counts.vendorBinarySize = 0;
    info.pAddressInfos = counts.addressInfoCount > 0 ? &addr : NULL;
    info.pVendorInfos = counts.vendorInfoCount > 0 ? &vend : NULL;

    rc = fn_ext(dev, &counts, &info);
    if (rc == VK_SUCCESS || rc == VK_INCOMPLETE) {
        if (out_has_fault) *out_has_fault = 1u;
        if (out_report) {
            out_report->flags = 1u;
            if (counts.addressInfoCount > 0) {
                out_report->flags |= 2u;
                out_report->address_kind = (uint32_t)addr.addressType;
                out_report->fault_address = addr.reportedAddress;
            }
            if (counts.vendorInfoCount > 0) {
                out_report->flags |= 8u;
                out_report->vendor_code = vend.vendorFaultCode;
                out_report->vendor_data = vend.vendorFaultData;
            }
        }
    }
    return (int32_t)rc;
}

/* Linux AMDGPU DRM_AMDGPU_CTX idle reset observer (matches vk/src/gpu/device_fault/amdgpu.rs). */
#define ZVKR_AMDGPU_CTX_IOCTL 0xc0106442UL

typedef union {
    struct {
        uint32_t op;
        uint32_t flags;
        uint32_t ctx_id;
        int32_t priority;
    } in;
    struct {
        uint64_t flags;
        uint32_t hangs;
        uint32_t reset_status;
    } state;
    struct {
        uint32_t ctx_id;
        uint32_t pad;
    } alloc;
} ZvkrAmdgpuCtxReq;

int32_t zvkr_amdgpu_open_observer(int64_t render_major, int64_t render_minor, int32_t *out_fd, uint32_t *out_ctx) {
    if (out_fd) *out_fd = -1;
    if (out_ctx) *out_ctx = 0;
    if (render_major < 0 || render_minor < 0) return -EINVAL;
    char path[64];
    snprintf(path, sizeof(path), "/dev/dri/renderD%lld", (long long)render_minor);
    int fd = open(path, O_RDWR | O_CLOEXEC);
    if (fd < 0) return -errno;
    struct stat st;
    if (fstat(fd, &st) != 0 || !S_ISCHR(st.st_mode) ||
        major(st.st_rdev) != (unsigned int)render_major ||
        minor(st.st_rdev) != (unsigned int)render_minor) {
        close(fd);
        return -ENODEV;
    }
    ZvkrAmdgpuCtxReq req;
    memset(&req, 0, sizeof(req));
    req.in.op = 1; /* AMDGPU_CTX_OP_ALLOC_CTX */
    if (ioctl(fd, ZVKR_AMDGPU_CTX_IOCTL, &req) != 0) {
        int e = -errno;
        close(fd);
        return e;
    }
    if (out_fd) *out_fd = fd;
    if (out_ctx) *out_ctx = req.alloc.ctx_id;
    return 0;
}

int32_t zvkr_amdgpu_query_reset_flags(int32_t fd, uint32_t ctx_id, uint64_t *out_flags) {
    if (out_flags) *out_flags = 0;
    if (fd < 0) return -EBADF;
    ZvkrAmdgpuCtxReq req;
    memset(&req, 0, sizeof(req));
    req.in.op = 4; /* AMDGPU_CTX_OP_QUERY_STATE2 */
    req.in.ctx_id = ctx_id;
    if (ioctl(fd, ZVKR_AMDGPU_CTX_IOCTL, &req) != 0) {
        return -errno;
    }
    if (out_flags) *out_flags = req.state.flags;
    return 0;
}

void zvkr_amdgpu_close_observer(int32_t fd, uint32_t ctx_id) {
    if (fd < 0) return;
    ZvkrAmdgpuCtxReq req;
    memset(&req, 0, sizeof(req));
    req.in.op = 2; /* AMDGPU_CTX_OP_FREE_CTX */
    req.in.ctx_id = ctx_id;
    (void)ioctl(fd, ZVKR_AMDGPU_CTX_IOCTL, &req);
    close(fd);
}

/* ============================================================================
 * Descriptor Heap Command Binding (VK_EXT_descriptor_heap)
 * ============================================================================ */

int32_t zvkr_cmd_bind_descriptor_heaps(
    uint64_t device_raw,
    uint64_t cmd_raw,
    uint64_t resource_addr,
    uint64_t resource_size,
    uint64_t resource_reserved,
    uint64_t sampler_addr,
    uint64_t sampler_size,
    uint64_t sampler_reserved
) {
    if (device_raw == 0 || cmd_raw == 0) return (int32_t)VK_ERROR_INITIALIZATION_FAILED;
    VkDevice dev = (VkDevice)(uintptr_t)device_raw;
    VkCommandBuffer cmd = (VkCommandBuffer)(uintptr_t)cmd_raw;
    if (resource_addr != 0 && resource_size != 0) {
        PFN_vkCmdBindResourceHeapEXT fn =
            (PFN_vkCmdBindResourceHeapEXT)vkGetDeviceProcAddr(dev, "vkCmdBindResourceHeapEXT");
        if (!fn) return (int32_t)VK_ERROR_EXTENSION_NOT_PRESENT;
        VkBindHeapInfoEXT info = {0};
        info.sType = VK_STRUCTURE_TYPE_BIND_HEAP_INFO_EXT;
        info.heapRange.address = resource_addr;
        info.heapRange.size = resource_size;
        info.reservedRangeOffset = 0;
        info.reservedRangeSize = resource_reserved;
        fn(cmd, &info);
    }
    if (sampler_addr != 0 && sampler_size != 0) {
        PFN_vkCmdBindSamplerHeapEXT fn =
            (PFN_vkCmdBindSamplerHeapEXT)vkGetDeviceProcAddr(dev, "vkCmdBindSamplerHeapEXT");
        if (!fn) return (int32_t)VK_ERROR_EXTENSION_NOT_PRESENT;
        VkBindHeapInfoEXT info = {0};
        info.sType = VK_STRUCTURE_TYPE_BIND_HEAP_INFO_EXT;
        info.heapRange.address = sampler_addr;
        info.heapRange.size = sampler_size;
        info.reservedRangeOffset = 0;
        info.reservedRangeSize = sampler_reserved;
        fn(cmd, &info);
    }
    return (int32_t)VK_SUCCESS;
}
