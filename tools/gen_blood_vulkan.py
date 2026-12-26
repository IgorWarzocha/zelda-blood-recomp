#!/usr/bin/env python3
"""Generate typed Blood Vulkan bindings (`blood/vulkan_sys/`) from `vk.xml`.

Reads `/usr/share/vulkan/registry/vk.xml` (or `--xml PATH`) and generates:
  - blood/vulkan_sys/src/vk_constants.blood  (Vulkan enums & bitflags)
  - blood/vulkan_sys/src/vk_structs.blood    (exact @repr(C) Vulkan structs)
  - blood/vulkan_sys/src/records.blood       (copies to and from C memory)
  - blood/vulkan_sys/src/raw.blood           (extern service VulkanRaw)
  - blood/vulkan_sys/csrc/vk_dispatch.c      (C11 libvulkan + EXT/KHR proc dispatch)

The Vulkan API Registry (`vk.xml`) is Copyright 2015-2026 The Khronos Group Inc.
and licensed under Apache-2.0 OR MIT. Checked-in outputs were generated from
`vulkan-headers` 1:1.4.363.0-1 (`vk.xml` SHA-256
`55ec60950cfb18c3575dcf5fd52741b2bb70eb1e466408f803a91049973ee6fb`). See
`blood/vulkan_sys/NOTICE`.
"""

from __future__ import annotations

import argparse
import pathlib
import re
import sys
import xml.etree.ElementTree as ET

ROOT = pathlib.Path(__file__).resolve().parent.parent
DEFAULT_XML = pathlib.Path("/usr/share/vulkan/registry/vk.xml")
OUT_DIR = ROOT / "blood" / "vulkan_sys"

# Exact Vulkan commands needed across vk/, nvn/, fsr/, and host/graphics.
TARGET_COMMANDS = [
    # Loader / Instance / Physical device
    "vkEnumerateInstanceVersion",
    "vkEnumerateInstanceExtensionProperties",
    "vkCreateInstance",
    "vkDestroyInstance",
    "vkEnumeratePhysicalDevices",
    "vkEnumerateDeviceExtensionProperties",
    "vkGetPhysicalDeviceFeatures",
    "vkGetPhysicalDeviceFeatures2",
    "vkGetPhysicalDeviceProperties",
    "vkGetPhysicalDeviceProperties2",
    "vkGetPhysicalDeviceQueueFamilyProperties",
    "vkGetPhysicalDeviceMemoryProperties",
    "vkGetPhysicalDeviceMemoryProperties2",
    "vkGetPhysicalDeviceFormatProperties",
    "vkGetPhysicalDeviceFormatProperties2",
    "vkGetPhysicalDeviceImageFormatProperties",
    "vkGetPhysicalDeviceImageFormatProperties2",
    "vkGetPhysicalDeviceExternalBufferProperties",
    "vkGetPhysicalDeviceSurfaceSupportKHR",
    "vkGetPhysicalDeviceSurfaceCapabilitiesKHR",
    "vkGetPhysicalDeviceSurfaceFormatsKHR",
    "vkGetPhysicalDeviceSurfacePresentModesKHR",
    "vkGetPhysicalDeviceCalibrateableTimeDomainsKHR",
    "vkGetPhysicalDeviceCooperativeMatrixPropertiesKHR",
    # Device / Queues
    "vkCreateDevice",
    "vkDestroyDevice",
    "vkGetDeviceQueue",
    "vkDeviceWaitIdle",
    "vkQueueWaitIdle",
    "vkQueueSubmit2",
    "vkQueueBindSparse",
    "vkQueuePresentKHR",
    # Surface / Swapchain
    "vkDestroySurfaceKHR",
    "vkCreateSwapchainKHR",
    "vkDestroySwapchainKHR",
    "vkGetSwapchainImagesKHR",
    "vkAcquireNextImageKHR",
    # Memory
    "vkAllocateMemory",
    "vkFreeMemory",
    "vkMapMemory",
    "vkUnmapMemory",
    "vkFlushMappedMemoryRanges",
    "vkInvalidateMappedMemoryRanges",
    "vkGetBufferMemoryRequirements",
    "vkGetBufferMemoryRequirements2",
    "vkGetDeviceBufferMemoryRequirements",
    "vkGetImageMemoryRequirements",
    "vkGetImageMemoryRequirements2",
    "vkGetImageSparseMemoryRequirements",
    "vkGetImageSubresourceLayout",
    "vkBindBufferMemory",
    "vkBindImageMemory",
    "vkGetBufferDeviceAddress",
    "vkGetMemoryFdPropertiesKHR",
    # Buffers / Images / Samplers / Views
    "vkCreateBuffer",
    "vkDestroyBuffer",
    "vkCreateImage",
    "vkDestroyImage",
    "vkCreateImageView",
    "vkDestroyImageView",
    "vkCreateSampler",
    "vkDestroySampler",
    # Sync
    "vkCreateFence",
    "vkDestroyFence",
    "vkResetFences",
    "vkGetFenceStatus",
    "vkWaitForFences",
    "vkCreateSemaphore",
    "vkDestroySemaphore",
    "vkGetSemaphoreCounterValue",
    "vkWaitSemaphores",
    "vkSignalSemaphore",
    "vkCreateEvent",
    "vkDestroyEvent",
    "vkGetEventStatus",
    "vkSetEvent",
    "vkResetEvent",
    # Queries & Timestamps
    "vkCreateQueryPool",
    "vkDestroyQueryPool",
    "vkResetQueryPool",
    "vkGetQueryPoolResults",
    "vkGetCalibratedTimestampsKHR",
    # Shaders / Descriptors / Pipelines
    "vkCreateShaderModule",
    "vkDestroyShaderModule",
    "vkCreateDescriptorSetLayout",
    "vkDestroyDescriptorSetLayout",
    "vkCreateDescriptorPool",
    "vkDestroyDescriptorPool",
    "vkResetDescriptorPool",
    "vkAllocateDescriptorSets",
    "vkFreeDescriptorSets",
    "vkUpdateDescriptorSets",
    "vkCreatePipelineLayout",
    "vkDestroyPipelineLayout",
    "vkCreatePipelineCache",
    "vkDestroyPipelineCache",
    "vkGetPipelineCacheData",
    "vkMergePipelineCaches",
    "vkCreateGraphicsPipelines",
    "vkCreateComputePipelines",
    "vkDestroyPipeline",
    "vkGetPipelineExecutableStatisticsKHR",
    # Command pools & buffers
    "vkCreateCommandPool",
    "vkDestroyCommandPool",
    "vkResetCommandPool",
    "vkAllocateCommandBuffers",
    "vkFreeCommandBuffers",
    "vkBeginCommandBuffer",
    "vkEndCommandBuffer",
    "vkResetCommandBuffer",
    # Command recording
    "vkCmdBindPipeline",
    "vkCmdBindDescriptorSets",
    "vkCmdPushConstants",
    "vkCmdPushDescriptorSet",
    "vkCmdBindIndexBuffer",
    "vkCmdBindVertexBuffers",
    "vkCmdBindVertexBuffers2",
    "vkCmdBeginRendering",
    "vkCmdEndRendering",
    "vkCmdDraw",
    "vkCmdDrawIndexed",
    "vkCmdDrawIndirect",
    "vkCmdDrawIndexedIndirect",
    "vkCmdDrawMeshTasksEXT",
    "vkCmdDrawMeshTasksIndirectEXT",
    "vkCmdDispatch",
    "vkCmdDispatchIndirect",
    "vkCmdCopyBuffer",
    "vkCmdCopyImage",
    "vkCmdBlitImage",
    "vkCmdCopyBufferToImage",
    "vkCmdCopyImageToBuffer",
    "vkCmdUpdateBuffer",
    "vkCmdFillBuffer",
    "vkCmdClearColorImage",
    "vkCmdClearDepthStencilImage",
    "vkCmdClearAttachments",
    "vkCmdPipelineBarrier2",
    "vkCmdSetEvent2",
    "vkCmdResetEvent2",
    "vkCmdWaitEvents2",
    "vkCmdSetFragmentShadingRateKHR",
    "vkCmdBeginConditionalRenderingEXT",
    "vkCmdEndConditionalRenderingEXT",
    "vkCmdBeginQuery",
    "vkCmdEndQuery",
    "vkCmdResetQueryPool",
    "vkCmdWriteTimestamp2",
    "vkCmdCopyQueryPoolResults",
    # Dynamic state (core 1.0–1.3 + EXT_extended_dynamic_state3)
    "vkCmdSetViewport",
    "vkCmdSetViewportWithCount",
    "vkCmdSetScissor",
    "vkCmdSetScissorWithCount",
    "vkCmdSetLineWidth",
    "vkCmdSetDepthBias",
    "vkCmdSetBlendConstants",
    "vkCmdSetDepthBounds",
    "vkCmdSetStencilCompareMask",
    "vkCmdSetStencilWriteMask",
    "vkCmdSetStencilReference",
    "vkCmdSetCullMode",
    "vkCmdSetFrontFace",
    "vkCmdSetPrimitiveTopology",
    "vkCmdSetDepthTestEnable",
    "vkCmdSetDepthWriteEnable",
    "vkCmdSetDepthCompareOp",
    "vkCmdSetDepthBoundsTestEnable",
    "vkCmdSetStencilTestEnable",
    "vkCmdSetStencilOp",
    "vkCmdSetRasterizerDiscardEnable",
    "vkCmdSetDepthBiasEnable",
    "vkCmdSetPrimitiveRestartEnable",
    "vkCmdSetPolygonModeEXT",
    "vkCmdSetRasterizationSamplesEXT",
    "vkCmdSetSampleMaskEXT",
    "vkCmdSetAlphaToCoverageEnableEXT",
    "vkCmdSetAlphaToOneEnableEXT",
    "vkCmdSetLogicOpEnableEXT",
    "vkCmdSetLogicOpEXT",
    "vkCmdSetColorBlendEnableEXT",
    "vkCmdSetColorBlendEquationEXT",
    "vkCmdSetColorWriteMaskEXT",
    "vkCmdSetDepthClampEnableEXT",
    "vkCmdSetDepthClipEnableEXT",
    "vkCmdSetDepthClipNegativeOneToOneEXT",
    "vkCmdSetProvokingVertexModeEXT",
    "vkCmdSetVertexInputEXT",
    "vkCmdSetPatchControlPointsEXT",
    "vkGetPhysicalDeviceFragmentShadingRatesKHR",
    "vkGetPipelineKeyKHR",
    "vkGetDeviceFaultReportsKHR",
    "vkRegisterCustomBorderColorEXT",
    "vkUnregisterCustomBorderColorEXT",
    "vkWriteSamplerDescriptorsEXT",
    "vkWriteResourceDescriptorsEXT",
    "vkCmdBindSamplerHeapEXT",
    "vkCmdBindResourceHeapEXT",
    "vkCmdPushDataEXT",
]

# Core enum / bitmask groups exported as Blood constants.
TARGET_ENUMS = [
    "VkResult",
    "VkStructureType",
    "VkFormat",
    "VkImageLayout",
    "VkImageType",
    "VkImageViewType",
    "VkImageTiling",
    "VkImageAspectFlagBits",
    "VkImageUsageFlagBits",
    "VkImageCreateFlagBits",
    "VkBufferUsageFlagBits",
    "VkBufferCreateFlagBits",
    "VkMemoryPropertyFlagBits",
    "VkMemoryHeapFlagBits",
    "VkMemoryAllocateFlagBits",
    "VkQueueFlagBits",
    "VkCommandPoolCreateFlagBits",
    "VkCommandBufferLevel",
    "VkCommandBufferUsageFlagBits",
    "VkPipelineBindPoint",
    "VkPipelineStageFlagBits2",
    "VkAccessFlagBits2",
    "VkShaderStageFlagBits",
    "VkDescriptorType",
    "VkDescriptorPoolCreateFlagBits",
    "VkDescriptorSetLayoutCreateFlagBits",
    "VkPrimitiveTopology",
    "VkPolygonMode",
    "VkCullModeFlagBits",
    "VkFrontFace",
    "VkCompareOp",
    "VkStencilOp",
    "VkBlendFactor",
    "VkBlendOp",
    "VkColorComponentFlagBits",
    "VkLogicOp",
    "VkDynamicState",
    "VkFilter",
    "VkSamplerMipmapMode",
    "VkSamplerAddressMode",
    "VkBorderColor",
    "VkComponentSwizzle",
    "VkSampleCountFlagBits",
    "VkAttachmentLoadOp",
    "VkAttachmentStoreOp",
    "VkSharingMode",
    "VkPresentModeKHR",
    "VkColorSpaceKHR",
    "VkCompositeAlphaFlagBitsKHR",
    "VkSurfaceTransformFlagBitsKHR",
    "VkIndexType",
    "VkQueryType",
    "VkQueryResultFlagBits",
    "VkSemaphoreType",
    "VkSemaphoreWaitFlagBits",
    "VkFenceCreateFlagBits",
    "VkSparseMemoryBindFlagBits",
    "VkDependencyFlagBits",
    "VkVertexInputRate",
    "VkProvokingVertexModeEXT",
    "VkTimeDomainKHR",
    "VkRenderingFlagBits",
    "VkPipelineCreateFlagBits",
    "VkCommandBufferResetFlagBits",
    "VkCommandPoolResetFlagBits",
    "VkComponentTypeKHR",
    "VkDescriptorBindingFlagBits",
    "VkDriverId",
    "VkExternalMemoryFeatureFlagBits",
    "VkExternalMemoryHandleTypeFlagBits",
    "VkFormatFeatureFlagBits",
    "VkFormatFeatureFlagBits2",
    "VkFragmentShadingRateCombinerOpKHR",
    "VkGraphicsPipelineLibraryFlagBitsEXT",
    "VkMemoryMapFlagBits",
    "VkPhysicalDeviceType",
    "VkPipelineCacheHeaderVersion",
    "VkPipelineCreateFlagBits2",
    "VkPipelineCreationFeedbackFlagBits",
    "VkPipelineExecutableStatisticFormatKHR",
    "VkPipelineShaderStageCreateFlagBits",
    "VkQueryControlFlagBits",
    "VkSamplerReductionMode",
    "VkScopeKHR",
    "VkShaderFloatControlsIndependence",
    "VkStencilFaceFlagBits",
    "VkSubgroupFeatureFlagBits",
    "VkDescriptorMappingSourceEXT",
    "VkSpirvResourceTypeFlagBitsEXT",
]

# Essential @repr(C) structs we want typed directly in Blood.
TARGET_STRUCTS = [
    "VkExtent2D",
    "VkExtent3D",
    "VkOffset2D",
    "VkOffset3D",
    "VkRect2D",
    "VkViewport",
    "VkComponentMapping",
    "VkImageSubresourceRange",
    "VkImageSubresourceLayers",
    "VkImageSubresource",
    "VkSubresourceLayout",
    "VkMemoryRequirements",
    "VkApplicationInfo",
    "VkInstanceCreateInfo",
    "VkDeviceQueueCreateInfo",
    "VkDeviceCreateInfo",
    "VkMemoryAllocateInfo",
    "VkMemoryAllocateFlagsInfo",
    "VkMappedMemoryRange",
    "VkBufferCreateInfo",
    "VkBufferDeviceAddressInfo",
    "VkImageCreateInfo",
    "VkImageViewCreateInfo",
    "VkSamplerCreateInfo",
    "VkFenceCreateInfo",
    "VkSemaphoreCreateInfo",
    "VkSemaphoreTypeCreateInfo",
    "VkSemaphoreWaitInfo",
    "VkSemaphoreSignalInfo",
    "VkEventCreateInfo",
    "VkQueryPoolCreateInfo",
    "VkShaderModuleCreateInfo",
    "VkDescriptorSetLayoutBinding",
    "VkDescriptorSetLayoutCreateInfo",
    "VkDescriptorPoolSize",
    "VkDescriptorPoolCreateInfo",
    "VkDescriptorSetAllocateInfo",
    "VkDescriptorBufferInfo",
    "VkDescriptorImageInfo",
    "VkWriteDescriptorSet",
    "VkPushConstantRange",
    "VkPipelineLayoutCreateInfo",
    "VkPipelineCacheCreateInfo",
    "VkPipelineShaderStageCreateInfo",
    "VkCommandPoolCreateInfo",
    "VkCommandBufferAllocateInfo",
    "VkCommandBufferBeginInfo",
    "VkBufferCopy",
    "VkBufferImageCopy",
    "VkImageCopy",
    "VkImageBlit",
    "VkBufferMemoryBarrier2",
    "VkImageMemoryBarrier2",
    "VkMemoryBarrier2",
    "VkDependencyInfo",
    "VkSemaphoreSubmitInfo",
    "VkCommandBufferSubmitInfo",
    "VkSubmitInfo2",
    "VkSparseMemoryBind",
    "VkSparseBufferMemoryBindInfo",
    "VkSparseImageOpaqueMemoryBindInfo",
    "VkSparseImageMemoryBind",
    "VkSparseImageMemoryBindInfo",
    "VkBindSparseInfo",
    "VkSwapchainCreateInfoKHR",
    "VkPresentInfoKHR",
    "VkSurfaceCapabilitiesKHR",
    "VkSurfaceFormatKHR",
    "VkColorBlendEquationEXT",
    "VkVertexInputBindingDescription2EXT",
    "VkVertexInputAttributeDescription2EXT",
    # Everything else the renderer fills or reads
    "VkBaseInStructure",
    "VkCalibratedTimestampInfoKHR",
    "VkClearAttachment",
    "VkClearColorValue",
    "VkClearDepthStencilValue",
    "VkClearRect",
    "VkClearValue",
    "VkComputePipelineCreateInfo",
    "VkConditionalRenderingBeginInfoEXT",
    "VkDescriptorSetLayoutBindingFlagsCreateInfo",
    "VkDeviceBufferMemoryRequirements",
    "VkDrawIndexedIndirectCommand",
    "VkDrawIndirectCommand",
    "VkExtensionProperties",
    "VkExternalBufferProperties",
    "VkExternalMemoryBufferCreateInfo",
    "VkFormatProperties",
    "VkFormatProperties2",
    "VkFormatProperties3",
    "VkGraphicsPipelineCreateInfo",
    "VkGraphicsPipelineLibraryCreateInfoEXT",
    "VkImageFormatListCreateInfo",
    "VkImageFormatProperties",
    "VkImageFormatProperties2",
    "VkImageViewUsageCreateInfo",
    "VkImportMemoryFdInfoKHR",
    "VkMemoryFdPropertiesKHR",
    "VkMemoryRequirements2",
    "VkPhysicalDeviceAttachmentFeedbackLoopLayoutFeaturesEXT",
    "VkPhysicalDeviceBorderColorSwizzleFeaturesEXT",
    "VkPhysicalDeviceCoherentMemoryFeaturesAMD",
    "VkPhysicalDeviceComputeShaderDerivativesFeaturesKHR",
    "VkPhysicalDeviceConditionalRenderingFeaturesEXT",
    "VkPhysicalDeviceCooperativeMatrixFeaturesKHR",
    "VkPhysicalDeviceCooperativeMatrixPropertiesKHR",
    "VkPhysicalDeviceCustomBorderColorFeaturesEXT",
    "VkPhysicalDeviceCustomBorderColorPropertiesEXT",
    "VkPhysicalDeviceDepthClipControlFeaturesEXT",
    "VkPhysicalDeviceDriverProperties",
    "VkPhysicalDeviceDrmPropertiesEXT",
    "VkPhysicalDeviceDynamicRenderingLocalReadFeatures",
    "VkPhysicalDeviceExtendedDynamicState2FeaturesEXT",
    "VkPhysicalDeviceExtendedDynamicState3FeaturesEXT",
    "VkPhysicalDeviceExtendedDynamicState3PropertiesEXT",
    "VkPhysicalDeviceExternalBufferInfo",
    "VkPhysicalDeviceFeatures",
    "VkPhysicalDeviceFeatures2",
    "VkPhysicalDeviceFragmentShadingRateFeaturesKHR",
    "VkPhysicalDeviceFragmentShadingRateKHR",
    "VkPhysicalDeviceFragmentShadingRatePropertiesKHR",
    "VkPhysicalDeviceGraphicsPipelineLibraryFeaturesEXT",
    "VkPhysicalDeviceGraphicsPipelineLibraryPropertiesEXT",
    "VkPhysicalDeviceIDProperties",
    "VkPhysicalDeviceImage2DViewOf3DFeaturesEXT",
    "VkPhysicalDeviceImageFormatInfo2",
    "VkPhysicalDeviceIndexTypeUint8Features",
    "VkPhysicalDeviceLegacyVertexAttributesFeaturesEXT",
    "VkPhysicalDeviceLimits",
    "VkPhysicalDeviceMaintenance3Properties",
    "VkPhysicalDeviceMaintenance4Properties",
    "VkPhysicalDeviceMaintenance5Features",
    "VkPhysicalDeviceMemoryBudgetPropertiesEXT",
    "VkPhysicalDeviceMemoryProperties",
    "VkPhysicalDeviceMemoryProperties2",
    "VkPhysicalDeviceMeshShaderFeaturesEXT",
    "VkPhysicalDeviceMeshShaderPropertiesEXT",
    "VkPhysicalDevicePipelineExecutablePropertiesFeaturesKHR",
    "VkPhysicalDeviceProperties",
    "VkPhysicalDeviceProperties2",
    "VkPhysicalDeviceProvokingVertexFeaturesEXT",
    "VkPhysicalDeviceRobustness2FeaturesKHR",
    "VkPhysicalDeviceSamplerFilterMinmaxProperties",
    "VkPhysicalDeviceSubgroupProperties",
    "VkPhysicalDeviceSubgroupSizeControlProperties",
    "VkPhysicalDeviceTexelBufferAlignmentProperties",
    "VkPhysicalDeviceVertexAttributeDivisorFeatures",
    "VkPhysicalDeviceVertexAttributeDivisorProperties",
    "VkPhysicalDeviceVertexInputDynamicStateFeaturesEXT",
    "VkPhysicalDeviceVulkan11Features",
    "VkPhysicalDeviceVulkan12Features",
    "VkPhysicalDeviceVulkan12Properties",
    "VkPhysicalDeviceVulkan13Features",
    "VkPhysicalDeviceVulkan13Properties",
    "VkPipelineColorBlendAttachmentState",
    "VkPipelineColorBlendStateCreateInfo",
    "VkPipelineCreateFlags2CreateInfo",
    "VkPipelineCreationFeedback",
    "VkPipelineCreationFeedbackCreateInfo",
    "VkPipelineDepthStencilStateCreateInfo",
    "VkPipelineDynamicStateCreateInfo",
    "VkPipelineExecutableInfoKHR",
    "VkPipelineExecutableInternalRepresentationKHR",
    "VkPipelineExecutablePropertiesKHR",
    "VkPipelineFragmentShadingRateStateCreateInfoKHR",
    "VkPipelineInfoKHR",
    "VkPipelineInputAssemblyStateCreateInfo",
    "VkPipelineLibraryCreateInfoKHR",
    "VkPipelineMultisampleStateCreateInfo",
    "VkPipelineRasterizationProvokingVertexStateCreateInfoEXT",
    "VkPipelineRasterizationStateCreateInfo",
    "VkPipelineRenderingCreateInfo",
    "VkPipelineShaderStageRequiredSubgroupSizeCreateInfo",
    "VkPipelineTessellationStateCreateInfo",
    "VkPipelineVertexInputStateCreateInfo",
    "VkPipelineViewportDepthClipControlCreateInfoEXT",
    "VkPipelineViewportStateCreateInfo",
    "VkRenderingAttachmentInfo",
    "VkRenderingFragmentShadingRateAttachmentInfoKHR",
    "VkRenderingInfo",
    "VkSamplerCustomBorderColorCreateInfoEXT",
    "VkSamplerReductionModeCreateInfo",
    "VkSpecializationInfo",
    "VkSpecializationMapEntry",
    "VkStencilOpState",
    "VkTimelineSemaphoreSubmitInfo",
    "VkVertexInputAttributeDescription",
    "VkVertexInputBindingDescription",
    # Extensions newer than the Rust bindings
    "VkTexelBufferDescriptorInfoEXT",
    "VkImageDescriptorInfoEXT",
    "VkResourceDescriptorInfoEXT",
    "VkBindHeapInfoEXT",
    "VkPushDataInfoEXT",
    "VkDescriptorSetAndBindingMappingEXT",
    "VkShaderDescriptorSetAndBindingMappingInfoEXT",
    "VkPhysicalDeviceDescriptorHeapPropertiesEXT",
    "VkPhysicalDeviceDescriptorHeapFeaturesEXT",
    "VkSamplerCustomBorderColorIndexCreateInfoEXT",
    "VkPhysicalDevicePipelineBinaryFeaturesKHR",
    "VkPipelineBinaryKeyKHR",
    "VkPhysicalDeviceDeviceGeneratedCommandsFeaturesEXT",
    "VkPhysicalDeviceDeviceGeneratedCommandsPropertiesEXT",
    "VkPhysicalDeviceFaultFeaturesKHR",
    "VkDeviceFaultInfoKHR",
    "VkPhysicalDeviceMaintenance8FeaturesKHR",
    "VkPhysicalDeviceMaintenance9FeaturesKHR",
    "VkPhysicalDeviceShaderFmaFeaturesKHR",
    "VkPhysicalDeviceMaintenance10FeaturesKHR",
    "VkPhysicalDeviceShaderMixedFloatDotProductFeaturesVALVE",
    "VkPhysicalDeviceShaderFloat8FeaturesEXT",
    "VkPhysicalDeviceCooperativeMatrix2FeaturesNV",
]

# Extension commands loaded dynamically via vkGetInstanceProcAddr / vkGetDeviceProcAddr.
INSTANCE_EXT_CMDS = {
    "vkDestroySurfaceKHR",
    "vkGetPhysicalDeviceSurfaceSupportKHR",
    "vkGetPhysicalDeviceSurfaceCapabilitiesKHR",
    "vkGetPhysicalDeviceSurfaceFormatsKHR",
    "vkGetPhysicalDeviceSurfacePresentModesKHR",
    "vkGetPhysicalDeviceCalibrateableTimeDomainsKHR",
    "vkGetPhysicalDeviceCooperativeMatrixPropertiesKHR",
    "vkGetPhysicalDeviceFragmentShadingRatesKHR",
}

DEVICE_EXT_CMDS = {
    "vkCreateSwapchainKHR",
    "vkDestroySwapchainKHR",
    "vkGetSwapchainImagesKHR",
    "vkAcquireNextImageKHR",
    "vkQueuePresentKHR",
    "vkGetMemoryFdPropertiesKHR",
    "vkGetCalibratedTimestampsKHR",
    "vkGetPipelineExecutableStatisticsKHR",
    "vkCmdSetFragmentShadingRateKHR",
    "vkCmdBeginConditionalRenderingEXT",
    "vkCmdEndConditionalRenderingEXT",
    "vkCmdDrawMeshTasksEXT",
    "vkCmdDrawMeshTasksIndirectEXT",
    "vkCmdPushDescriptorSet",
    "vkCmdSetPolygonModeEXT",
    "vkCmdSetRasterizationSamplesEXT",
    "vkCmdSetSampleMaskEXT",
    "vkCmdSetAlphaToCoverageEnableEXT",
    "vkCmdSetAlphaToOneEnableEXT",
    "vkCmdSetLogicOpEnableEXT",
    "vkCmdSetLogicOpEXT",
    "vkCmdSetColorBlendEnableEXT",
    "vkCmdSetColorBlendEquationEXT",
    "vkCmdSetColorWriteMaskEXT",
    "vkCmdSetDepthClampEnableEXT",
    "vkCmdSetDepthClipEnableEXT",
    "vkCmdSetDepthClipNegativeOneToOneEXT",
    "vkCmdSetProvokingVertexModeEXT",
    "vkCmdSetVertexInputEXT",
    "vkCmdSetPatchControlPointsEXT",
    "vkGetPipelineKeyKHR",
    "vkGetDeviceFaultReportsKHR",
    "vkRegisterCustomBorderColorEXT",
    "vkUnregisterCustomBorderColorEXT",
    "vkWriteSamplerDescriptorsEXT",
    "vkWriteResourceDescriptorsEXT",
    "vkCmdBindSamplerHeapEXT",
    "vkCmdBindResourceHeapEXT",
    "vkCmdPushDataEXT",
}

BLOOD_KEYWORDS = {
    "type", "in", "fn", "let", "mut", "move", "match", "loop", "for", "while",
    "if", "else", "return", "break", "continue", "struct", "enum", "trait",
    "impl", "service", "layer", "needs", "fails", "provide", "defer", "errdefer",
    "region", "recur", "true", "false", "const", "pub", "priv", "mod", "as",
    "view", "linear", "where", "requires", "ensures", "is", "ref", "self",
}


def snake(name: str) -> str:
    stem = name[2:] if name.startswith("vk") else name
    s = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", stem)
    s = re.sub(r"([A-Z]+)([A-Z][a-z])", r"\1_\2", s)
    return s.lower()


def safe_ident(name: str) -> str:
    # Convert camelCase field/param names to snake_case and escape Blood keywords.
    s = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", name).lower()
    if s in BLOOD_KEYWORDS:
        return f"v_{s}"
    return s


def parse_int_val(s: str) -> int | None:
    s = s.strip()
    if s.startswith("(") and s.endswith(")"):
        s = s[1:-1].strip()
    s = s.rstrip("uUlLfF")
    if s.startswith("~"):
        inner = parse_int_val(s[1:])
        return None if inner is None else (~inner) & 0xFFFFFFFF
    try:
        return int(s, 0)
    except ValueError:
        return None


def collect_enums(root: ET.Element) -> tuple[dict[str, tuple[str, int]], dict[str, str]]:
    """Return (const_name -> (blood_type, int_value), enum_name -> blood_type)."""
    enum_types: dict[str, str] = {}
    constants: dict[str, tuple[str, int]] = {}
    aliases: dict[str, str] = {}

    # Track 64-bit bitmask enums
    bitmask64 = set()
    for e in root.findall("./enums"):
        if e.attrib.get("bitwidth") == "64":
            bitmask64.add(e.attrib["name"])

    def btype_for(ename: str) -> str:
        if ename in bitmask64:
            return "u64"
        if ename == "VkResult":
            return "i32"
        if "FlagBits" in ename:
            return "u32"
        return "u32"

    # Base <enums> blocks
    for e in root.findall("./enums"):
        ename = e.attrib.get("name", "")
        if ename not in TARGET_ENUMS:
            continue
        bt = btype_for(ename)
        enum_types[ename] = bt
        for item in e.findall("enum"):
            cname = item.attrib["name"]
            if "alias" in item.attrib:
                aliases[cname] = item.attrib["alias"]
                continue
            if "bitpos" in item.attrib:
                val = 1 << int(item.attrib["bitpos"])
            elif "value" in item.attrib:
                val = parse_int_val(item.attrib["value"])
                if val is None:
                    continue
            else:
                continue
            constants[cname] = (bt, val)

    # Extension / feature additions to target enums
    def process_require(req: ET.Element, ext_num: int | None) -> None:
        for item in req.findall("enum"):
            extends = item.attrib.get("extends")
            if extends not in TARGET_ENUMS:
                continue
            cname = item.attrib["name"]
            bt = btype_for(extends)
            enum_types[extends] = bt
            if "alias" in item.attrib:
                aliases[cname] = item.attrib["alias"]
                continue
            if "bitpos" in item.attrib:
                val = 1 << int(item.attrib["bitpos"])
            elif "offset" in item.attrib:
                en = int(item.attrib.get("extnumber", ext_num or 0))
                if en == 0:
                    continue
                val = 1000000000 + (en - 1) * 1000 + int(item.attrib["offset"])
                if item.attrib.get("dir") == "-":
                    val = -val
            elif "value" in item.attrib:
                val = parse_int_val(item.attrib["value"])
                if val is None:
                    continue
            else:
                continue
            constants.setdefault(cname, (bt, val))

    for feat in root.findall("./feature"):
        if feat.attrib.get("api", "vulkan") and "vulkan" not in feat.attrib.get("api", "vulkan").split(","):
            continue
        for req in feat.findall("require"):
            process_require(req, None)

    for ext in root.findall("./extensions/extension"):
        if ext.attrib.get("supported") == "disabled":
            continue
        en = int(ext.attrib.get("number", 0))
        for req in ext.findall("require"):
            process_require(req, en)

    # Resolve aliases
    for _ in range(4):
        for cname, target in list(aliases.items()):
            if cname not in constants and target in constants:
                constants[cname] = constants[target]

    return constants, enum_types


def build_type_maps(root: ET.Element):
    handles: set[str] = set()
    enums: set[str] = set()
    bitmasks32: set[str] = set()
    bitmasks64: set[str] = set()
    basetypes: dict[str, str] = {
        "uint8_t": "u8",
        "int8_t": "i8",
        "uint16_t": "u16",
        "int16_t": "i16",
        "uint32_t": "u32",
        "int32_t": "i32",
        "uint64_t": "u64",
        "int64_t": "i64",
        "size_t": "u64",
        "float": "f32",
        "double": "f64",
        "char": "u8",
        "int": "i32",
        "VkBool32": "u32",
        "VkFlags": "u32",
        "VkFlags64": "u64",
        "VkDeviceSize": "u64",
        "VkDeviceAddress": "u64",
        "VkSampleMask": "u32",
    }

    for t in root.findall("./types/type"):
        cat = t.attrib.get("category")
        name = t.attrib.get("name") or (t.find("name").text if t.find("name") is not None else None)
        if not name:
            continue
        if cat == "handle":
            handles.add(name)
        elif cat == "enum":
            enums.add(name)
        elif cat == "bitmask":
            ttext = "".join(t.itertext())
            if "VkFlags64" in ttext or name.endswith("Flags2") or name.endswith("Flags2KHR"):
                bitmasks64.add(name)
            else:
                bitmasks32.add(name)

    for e in root.findall("./enums"):
        if e.attrib.get("bitwidth") == "64":
            bitmasks64.add(e.attrib["name"])

    return handles, enums, bitmasks32, bitmasks64, basetypes


def declaration(elem: ET.Element) -> str:
    """Member text without its comment, which may hold colons and brackets."""
    parts = [elem.text or ""]
    for child in elem:
        if child.tag != "comment":
            parts.append("".join(child.itertext()))
        parts.append(child.tail or "")
    return "".join(parts)


# Structures renamed when their extension was promoted, filled by main().
STRUCT_ALIASES: dict[str, str] = {}

# Array lengths named in vk.xml, filled by main().
API_CONSTANTS: dict[str, int] = {}


def parse_member(elem: ET.Element) -> tuple[str, str, int, list[int]]:
    """Return (c_type, name, ptr_depth, array_dims)."""
    t_elem = elem.find("type")
    n_elem = elem.find("name")
    assert t_elem is not None and n_elem is not None
    ctype = t_elem.text.strip()
    ctype = STRUCT_ALIASES.get(ctype, ctype)
    mname = n_elem.text.strip()
    # Count pointers between type and name
    full = declaration(elem)
    before_name = full.split(mname)[0]
    ptr_depth = before_name.count("*")
    after_name = full[len(before_name) + len(mname):]
    dims: list[int] = []
    for dm in re.finditer(r"\[([^\]]+)\]", after_name):
        raw_d = dm.group(1).strip()
        if raw_d.isdigit():
            dims.append(int(raw_d))
        elif raw_d == "VK_MAX_PHYSICAL_DEVICE_NAME_SIZE":
            dims.append(256)
        elif raw_d == "VK_UUID_SIZE":
            dims.append(16)
        elif raw_d == "VK_MAX_MEMORY_TYPES":
            dims.append(32)
        elif raw_d == "VK_MAX_MEMORY_HEAPS":
            dims.append(16)
        elif raw_d == "VK_MAX_EXTENSION_NAME_SIZE":
            dims.append(256)
        elif raw_d == "VK_MAX_DESCRIPTION_SIZE":
            dims.append(256)
        elif raw_d in API_CONSTANTS:
            dims.append(API_CONSTANTS[raw_d])
        else:
            raise SystemExit(f"unknown array length {raw_d} in {full}")
    return ctype, mname, ptr_depth, dims


def blood_type_for(
    ctype: str,
    ptr_depth: int,
    dims: list[int],
    handles: set[str],
    enums: set[str],
    bitmasks32: set[str],
    bitmasks64: set[str],
    basetypes: dict[str, str],
    struct_set: set[str],
) -> str:
    if ptr_depth > 0:
        return "u64"
    if ctype in handles:
        base = "u64"
    elif ctype in bitmasks64:
        base = "u64"
    elif ctype in bitmasks32:
        base = "u32"
    elif ctype in enums:
        base = "i32" if ctype == "VkResult" else "u32"
    elif ctype in basetypes:
        base = basetypes[ctype]
    elif ctype in struct_set:
        base = ctype
    else:
        base = "u64"
    for d in reversed(dims):
        base = f"[{base}; {d}]"
    return base


def c_abi_type_for(
    ctype: str,
    ptr_depth: int,
    handles: set[str],
    enums: set[str],
    bitmasks32: set[str],
    bitmasks64: set[str],
    basetypes: dict[str, str],
) -> str:
    """Flat C ABI type passed across Blood <-> vk_dispatch.c."""
    if ptr_depth > 0:
        return "uint64_t"
    if ctype in handles:
        return "uint64_t"
    if ctype in bitmasks64:
        return "uint64_t"
    if ctype in bitmasks32:
        return "uint32_t"
    if ctype in enums:
        return "int32_t" if ctype == "VkResult" else "uint32_t"
    c_map = {
        "uint8_t": "uint8_t",
        "int8_t": "int8_t",
        "uint16_t": "uint16_t",
        "int16_t": "int16_t",
        "uint32_t": "uint32_t",
        "int32_t": "int32_t",
        "uint64_t": "uint64_t",
        "int64_t": "int64_t",
        "size_t": "uint64_t",
        "float": "float",
        "double": "double",
        "char": "uint8_t",
        "int": "int32_t",
        "VkBool32": "uint32_t",
        "VkFlags": "uint32_t",
        "VkFlags64": "uint64_t",
        "VkDeviceSize": "uint64_t",
        "VkDeviceAddress": "uint64_t",
        "VkSampleMask": "uint32_t",
    }
    return c_map.get(ctype, "uint64_t")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--xml", type=pathlib.Path, default=DEFAULT_XML)
    args = ap.parse_args()

    tree = ET.parse(args.xml)
    root = tree.getroot()
    handles, enums, bitmasks32, bitmasks64, basetypes = build_type_maps(root)
    constants, _ = collect_enums(root)

    for e in root.findall("./enums/enum"):
        if e.attrib.get("value", "").isdigit():
            API_CONSTANTS[e.attrib["name"]] = int(e.attrib["value"])

    # Map struct definitions
    struct_elems: dict[str, ET.Element] = {}
    for t in root.findall("./types/type"):
        if t.attrib.get("category") in ("struct", "union") and "name" in t.attrib:
            struct_elems[t.attrib["name"]] = t

    STRUCT_ALIASES.update({
        t.attrib["name"]: t.attrib["alias"]
        for t in root.findall("./types/type")
        if t.attrib.get("category") == "struct" and "alias" in t.attrib
    })

    # Order TARGET_STRUCTS topologically so nested structs appear before parents
    struct_set = set(TARGET_STRUCTS)
    ordered_structs: list[str] = []
    visiting: set[str] = set()
    visited: set[str] = set()

    def visit_struct(sname: str) -> None:
        sname = STRUCT_ALIASES.get(sname, sname)
        if sname in visited or sname not in struct_elems:
            return
        if sname in visiting:
            return
        visiting.add(sname)
        for m in struct_elems[sname].findall("member"):
            if m.attrib.get("api") == "vulkansc":
                continue
            ct, _, ptr_d, _ = parse_member(m)
            if ptr_d == 0 and ct in struct_elems:
                struct_set.add(ct)
                visit_struct(ct)
        visiting.remove(sname)
        visited.add(sname)
        ordered_structs.append(sname)

    wanted = list(TARGET_STRUCTS)
    for c in root.findall("./commands/command"):
        name = c.find("proto/name")
        if name is None or name.text not in TARGET_COMMANDS:
            continue
        for param in c.findall("param"):
            ct = param.find("type").text.strip()
            ct = STRUCT_ALIASES.get(ct, ct)
            # Host allocation callbacks are always null here.
            if ct in struct_elems and ct != "VkAllocationCallbacks":
                wanted.append(ct)
    struct_set.update(wanted)
    for s in wanted:
        visit_struct(s)

    # Parse commands (resolving aliases)
    cmd_elems: dict[str, ET.Element] = {}
    cmd_aliases: dict[str, str] = {}
    for c in root.findall("./commands/command"):
        if "alias" in c.attrib and "name" in c.attrib:
            cmd_aliases[c.attrib["name"]] = c.attrib["alias"]
        else:
            p = c.find("proto/name")
            if p is not None:
                cmd_elems[p.text] = c

    resolved_cmds: list[tuple[str, ET.Element]] = []
    for cname in TARGET_COMMANDS:
        actual = cname
        while actual in cmd_aliases and actual not in cmd_elems:
            actual = cmd_aliases[actual]
        if actual not in cmd_elems:
            print(f"WARNING: command {cname} not found in vk.xml", file=sys.stderr)
            continue
        resolved_cmds.append((cname, cmd_elems[actual]))

    (OUT_DIR / "src").mkdir(parents=True, exist_ok=True)
    (OUT_DIR / "csrc").mkdir(parents=True, exist_ok=True)

    # 1. Generate vk_constants.blood
    const_lines = [
        "namespace vulkan_sys",
        "",
        "// AUTO-GENERATED by tools/gen_blood_vulkan.py from vk.xml. Do not edit by hand.",
        "",
        "pub const VK_TRUE: u32 = 1",
        "pub const VK_FALSE: u32 = 0",
        "pub const VK_WHOLE_SIZE: u64 = std.u64.MAX",
        "pub const VK_REMAINING_MIP_LEVELS: u32 = std.u32.MAX",
        "pub const VK_REMAINING_ARRAY_LAYERS: u32 = std.u32.MAX",
        "pub const VK_QUEUE_FAMILY_IGNORED: u32 = std.u32.MAX",
        "pub const VK_SUBPASS_EXTERNAL: u32 = std.u32.MAX",
        "pub const VK_API_VERSION_1_0: u32 = (1 << 22)",
        "pub const VK_API_VERSION_1_3: u32 = (1 << 22) | (3 << 12)",
        "pub const VK_API_VERSION_1_4: u32 = (1 << 22) | (4 << 12)",
        "",
    ]
    for cname in sorted(constants.keys()):
        bt, val = constants[cname]
        if bt == "u32":
            val_str = f"0x{val & 0xFFFFFFFF:x}" if val >= 16 or val < 0 else str(val)
        elif bt == "u64":
            val_str = f"0x{val & 0xFFFFFFFFFFFFFFFF:x}" if val >= 16 or val < 0 else str(val)
        else:
            val_str = str(val)
        const_lines.append(f"pub const {cname}: {bt} = {val_str}")
    (OUT_DIR / "src" / "vk_constants.blood").write_text("\n".join(const_lines) + "\n")

    # 2. Generate vk_structs.blood
    struct_lines = [
        "namespace vulkan_sys",
        "",
        "// AUTO-GENERATED by tools/gen_blood_vulkan.py from vk.xml. Do not edit by hand.",
        "// Pointer fields use `u64` raw addresses so every struct matches C11 <vulkan/vulkan.h> layout.",
        "",
    ]
    struct_sizes: dict[str, tuple[int, int, bool]] = {}  # name -> (size, align, is_copy)
    def type_layout(bt: str) -> tuple[int, int, bool]:
        if bt in ("u8", "i8", "bool"):
            return (1, 1, True)
        if bt in ("u16", "i16"):
            return (2, 2, True)
        if bt in ("u32", "i32", "f32"):
            return (4, 4, True)
        if bt in ("u64", "i64", "f64"):
            return (8, 8, True)
        if bt in struct_sizes:
            return struct_sizes[bt]
        m = re.match(r"^\[([^;]+);\s*(\d+)\]$", bt)
        if m:
            es, ea, ec = type_layout(m.group(1).strip())
            n = int(m.group(2))
            return (es * n, ea, ec)
        return (8, 8, False)

    def zero(bt: str) -> str:
        if bt.startswith("["):
            inner, count = bt[1:-1].rsplit(";", 1)
            return f"[{zero(inner)};{count}]"
        if bt in struct_sizes:
            return f"{bt}.empty()"
        return "0.0" if bt in ("f32", "f64") else "0"

    valid_structs: list[str] = []
    has_next: dict[str, bool] = {}
    for sname in ordered_structs:
        elem = struct_elems[sname]
        members = [m for m in elem.findall("member") if m.attrib.get("api") != "vulkansc"]
        if any(":" in declaration(m) for m in members):
            raise SystemExit(f"{sname} uses bitfields")
        if elem.attrib["category"] == "union":
            size, align = 0, 1
            for m in members:
                ct, _, ptr_d, dims = parse_member(m)
                bt = blood_type_for(ct, ptr_d, dims, handles, enums, bitmasks32, bitmasks64, basetypes, struct_set)
                fs, fa, _ = type_layout(bt)
                size, align = max(size, fs), max(align, fa)
            size = (size + align - 1) // align * align
            word = "u64" if align == 8 else "u32"
            struct_sizes[sname] = (size, align, True)
            valid_structs.append(sname)
            struct_lines += [
                "/// A union, as raw words.",
                "@repr(C) @derive(Copy)",
                f"pub struct {sname} {{",
                f"    pub words: [{word}; {size // align}]",
                "}",
                "",
                f"pub fn {sname}.empty() -> {sname} {{",
                f"    {sname} {{ words: [0; {size // align}] }}",
                "}",
                "",
            ]
            continue
        fields = []
        s_type = None
        for m in members:
            ct, mn, ptr_d, dims = parse_member(m)
            bt = blood_type_for(ct, ptr_d, dims, handles, enums, bitmasks32, bitmasks64, basetypes, struct_set)
            if mn == "sType" and "values" in m.attrib:
                s_type = m.attrib["values"]
            if ptr_d == 0 and ct not in handles and ct not in bitmasks32 and ct not in bitmasks64 and ct not in enums and ct not in basetypes and ct not in valid_structs:
                raise SystemExit(f"{sname}.{mn} has unsupported type {ct}")
            fields.append((safe_ident(mn), bt))
        valid_structs.append(sname)
        has_next[sname] = any(fname == "p_next" for fname, _ in fields)
        off = 0
        max_align = 1
        all_copy = True
        for _, bt in fields:
            fs, fa, fc = type_layout(bt)
            max_align = max(max_align, fa)
            if off % fa != 0:
                off += fa - (off % fa)
            off += fs
            all_copy = all_copy and fc
        if off % max_align != 0:
            off += max_align - (off % max_align)
        assert all_copy, sname
        struct_sizes[sname] = (off, max_align, True)
        derive = "@repr(C) @derive(Copy)"
        struct_lines.append(derive)
        struct_lines.append(f"pub struct {sname} {{")
        for fname, bt in fields:
            struct_lines.append(f"    pub {fname}: {bt}")
        struct_lines += ["}", "", f"/// Zeroed{', with its structure type set' if s_type else ''}.", f"pub fn {sname}.empty() -> {sname} {{", f"    {sname} {{"]
        for fname, bt in fields:
            value = s_type if fname == "s_type" and s_type else zero(bt)
            struct_lines.append(f"        {fname}: {value}")
        struct_lines += ["    }", "}", ""]
    (OUT_DIR / "src" / "vk_structs.blood").write_text("\n".join(struct_lines) + "\n")

    # Copies between Blood values and the memory Vulkan reads. An extern function
    # cannot be generic, so every type gets a signature over the same C function.
    records = [("u8", "0"), ("u32", "0"), ("i32", "0"), ("u64", "0"), ("f32", "0.0")]
    records += [(sname, f"{sname}.empty()") for sname in valid_structs]
    record_lines = [
        "namespace vulkan_sys",
        "",
        "// AUTO-GENERATED by tools/gen_blood_vulkan.py from vk.xml. Do not edit by hand.",
        "",
        "/// Copies between Blood values and stable memory.",
        "pub shareable extern service VulkanMemory {",
        '    fn address_of_words(mut words: [u64]) -> u64 = "zvk_ptr_u64_mut"',
    ]
    for bt, _ in records:
        record_lines.append(f'    fn store_{snake(bt)}(at: u64, values: [{bt}], size: u64) = "zvk_store"')
        record_lines.append(f'    fn load_{snake(bt)}(at: u64, mut values: [{bt}], size: u64) = "zvk_load"')
    record_lines += ["}", ""]
    for bt, blank in records:
        name = snake(bt)
        size = f"std.mem.size_of<{bt}>()"
        # Structures get methods; numbers have none of their own, so the arena does it.
        if has_next.get(bt):
            record_lines += [
                "/// Put this at the front of a `pNext` chain and return its own address.",
                f"pub fn {bt}.chain(move v: {bt}, mut a: CallArena, mut head: u64) -> u64 needs {{ VulkanMemory }} {{",
                "    v.p_next = head",
                "    head = v.put(mut a)",
                "    head",
                "}",
                "",
            ]
        if bt.startswith("Vk"):
            put, put_all = f"{bt}.put(v: {bt}, mut a: CallArena)", f"{bt}.put_all(values: [{bt}], mut a: CallArena)"
            read, read_all = f"{bt}.read(a: CallArena, at: u64)", f"{bt}.read_all(a: CallArena, at: u64, count: u64)"
        else:
            put, put_all = f"CallArena.put_{bt}(mut a: CallArena, v: {bt})", f"CallArena.put_{bt}s(mut a: CallArena, values: [{bt}])"
            read, read_all = f"CallArena.read_{bt}(a: CallArena, at: u64)", f"CallArena.read_{bt}s(a: CallArena, at: u64, count: u64)"
        record_lines += [
            f"pub fn {put} -> u64 needs {{ VulkanMemory }} {{",
            f"    let at = a.reserve({size})",
            f"    VulkanMemory.store_{name}(at, [v], {size})",
            "    at",
            "}",
            "",
            f"pub fn {put_all} -> u64 needs {{ VulkanMemory }} {{",
            "    if values.len() == 0 {",
            "        return 0",
            "    }",
            f"    let at = a.reserve({size} * values.len())",
            f"    VulkanMemory.store_{name}(at, values, {size})",
            "    at",
            "}",
            "",
            f"pub fn {read} -> {bt} needs {{ VulkanMemory }} {{",
            f"    a.check(at, {size})",
            f"    let out: [{bt}; 1] = [{blank}; 1]",
            f"    VulkanMemory.load_{name}(at, mut out, {size})",
            "    out[0]",
            "}",
            "",
            f"pub fn {read_all} -> Vec<{bt}> needs {{ VulkanMemory }} {{",
            f"    let out: Vec<{bt}> = Vec.filled(count, {blank})",
            "    if count > 0 {",
            f"        a.check(at, {size} * count)",
            f"        VulkanMemory.load_{name}(at, mut out, {size})",
            "    }",
            "    out",
            "}",
            "",
        ]
    (OUT_DIR / "src" / "records.blood").write_text("\n".join(record_lines))

    # 3. Generate raw.blood (`extern service VulkanRaw`) + csrc/vk_dispatch.c
    raw_lines = [
        "namespace vulkan_sys",
        "",
        "// AUTO-GENERATED by tools/gen_blood_vulkan.py from vk.xml. Do not edit by hand.",
        "// Every Vulkan handle and pointer crosses as `u64` to match `csrc/vk_dispatch.c`.",
        "",
        "pub shareable extern service VulkanRaw {",
        '    fn default_env(name: std.ffi.CStr, value: std.ffi.CStr) = "zvk_default_env"',
        '    fn init_instance(instance: u64) = "zvk_init_instance"',
        '    fn init_device(device: u64) = "zvk_init_device"',
    ]

    c_lines = [
        "/* AUTO-GENERATED by tools/gen_blood_vulkan.py from vk.xml. Do not edit by hand. */",
        "#include <stdint.h>",
        "#include <stddef.h>",
        "#include <pthread.h>",
        "#include <stdlib.h>",
        "#include <string.h>",
        "#include <vulkan/vulkan.h>",
        "",
        "/* The window and the game may share a queue, which Vulkan lets one thread use at a time. */",
        "static pthread_mutex_t g_queue_lock = PTHREAD_MUTEX_INITIALIZER;",
        "",
        "/* Loaded extension entry points (populated by zvk_init_instance / zvk_init_device). */",
        "typedef struct {",
    ]
    for cname, _ in resolved_cmds:
        if cname in INSTANCE_EXT_CMDS or cname in DEVICE_EXT_CMDS:
            c_lines.append(f"    PFN_{cname} pfn_{cname};")
    c_lines.append("} ZvkDispatch;")
    c_lines.append("static ZvkDispatch g_zvk;")
    c_lines.append("")
    c_lines.append("void zvk_init_instance(uint64_t instance_raw) {")
    c_lines.append("    VkInstance inst = (VkInstance)(uintptr_t)instance_raw;")
    for cname, _ in resolved_cmds:
        if cname in INSTANCE_EXT_CMDS:
            c_lines.append(f'    g_zvk.pfn_{cname} = (PFN_{cname})vkGetInstanceProcAddr(inst, "{cname}");')
    c_lines.append("}")
    c_lines.append("")
    c_lines.append("void zvk_init_device(uint64_t device_raw) {")
    c_lines.append("    VkDevice dev = (VkDevice)(uintptr_t)device_raw;")
    for cname, _ in resolved_cmds:
        if cname in DEVICE_EXT_CMDS:
            c_lines.append(f'    g_zvk.pfn_{cname} = (PFN_{cname})vkGetDeviceProcAddr(dev, "{cname}");')
    c_lines.append("}")
    c_lines.append("")
    c_lines.append("/* Slice address-of helpers for passing stack @repr(C) structs & out-buffers to VulkanRaw. */")
    c_lines.append("uint64_t zvk_ptr_u32_mut(uint32_t *p, uint64_t len) { (void)len; return (uint64_t)(uintptr_t)p; }")
    c_lines.append("uint64_t zvk_ptr_u64_mut(uint64_t *p, uint64_t len) { (void)len; return (uint64_t)(uintptr_t)p; }")
    c_lines.append("uint64_t zvk_ptr_u64_ro(const uint64_t *p, uint64_t len) { (void)len; return (uint64_t)(uintptr_t)p; }")
    c_lines.append("uint64_t zvk_ptr_any(const void *p, uint64_t len) { (void)len; return (uint64_t)(uintptr_t)p; }")
    c_lines.append("/* Mesa reads these when the driver loads. A value the user set wins. */")
    c_lines.append("void zvk_default_env(const char *name, const char *value) { setenv(name, value, 0); }")
    c_lines.append("void zvk_store(uint64_t at, const void *p, uint64_t len, uint64_t size) {")
    c_lines.append("    uint64_t bytes = len * size;")
    c_lines.append("    if (bytes <= 512 && (((uintptr_t)at | (uintptr_t)p) & 7) == 0) {")
    c_lines.append("        uint64_t *dst = (uint64_t *)(uintptr_t)at;")
    c_lines.append("        const uint64_t *src = (const uint64_t *)p;")
    c_lines.append("        uint64_t words = bytes >> 3;")
    c_lines.append("        for (uint64_t i = 0; i < words; ++i) dst[i] = src[i];")
    c_lines.append("        uint64_t tail = words << 3;")
    c_lines.append("        if (bytes & 4) { *(uint32_t *)((uint8_t *)dst + tail) = *(const uint32_t *)((const uint8_t *)src + tail); tail += 4; }")
    c_lines.append("        if (bytes & 3) { memcpy((uint8_t *)dst + tail, (const uint8_t *)src + tail, bytes - tail); }")
    c_lines.append("        return;")
    c_lines.append("    }")
    c_lines.append("    memcpy((void *)(uintptr_t)at, p, bytes);")
    c_lines.append("}")
    c_lines.append("void zvk_load(uint64_t at, void *p, uint64_t len, uint64_t size) { memcpy(p, (const void *)(uintptr_t)at, len * size); }")
    c_lines.append("")

    # Emit each Vulkan command wrapper
    for cname, celem in resolved_cmds:
        proto = celem.find("proto")
        assert proto is not None
        ret_ctype = proto.find("type").text.strip()
        ret_blood = "" if ret_ctype == "void" else (
            " -> " + blood_type_for(ret_ctype, 0, [], handles, enums, bitmasks32, bitmasks64, basetypes, struct_set)
        )
        ret_c = "void" if ret_ctype == "void" else c_abi_type_for(ret_ctype, 0, handles, enums, bitmasks32, bitmasks64, basetypes)

        params = [p for p in celem.findall("param") if p.attrib.get("api") != "vulkansc"]
        b_params = []
        c_params = []
        c_call_args = []
        skip_cmd = False
        for p in params:
            pct, pmn, ptr_d, dims = parse_member(p)
            if dims:
                # Array parameter decays to pointer in C ABI (e.g. blendConstants[4])
                ptr_d = 1
                dims = []
            # Skip any non-pointer struct by value (e.g., VkClearColorValue) — pass as u64 ptr instead
            if ptr_d == 0 and pct not in handles and pct not in bitmasks32 and pct not in bitmasks64 and pct not in enums and pct not in basetypes:
                skip_cmd = True
                break
            b_t = blood_type_for(pct, ptr_d, [], handles, enums, bitmasks32, bitmasks64, basetypes, struct_set)
            c_t = c_abi_type_for(pct, ptr_d, handles, enums, bitmasks32, bitmasks64, basetypes)
            bn = safe_ident(pmn)
            b_params.append(f"{bn}: {b_t}")
            c_params.append(f"{c_t} {bn}")

            # Cast argument back to exact Vulkan C type
            p_raw_text = "".join(p.itertext())
            is_const = "const " in p_raw_text
            stars = "*" * ptr_d
            if ptr_d > 0:
                const_q = "const " if is_const else ""
                c_call_args.append(f"({const_q}{pct} {stars})(uintptr_t){bn}")
            elif pct in handles:
                c_call_args.append(f"({pct})(uintptr_t){bn}")
            else:
                c_call_args.append(f"({pct}){bn}")

        if skip_cmd:
            continue

        fn_snake = snake(cname)
        sym = f"zvk_{fn_snake}"
        raw_lines.append(f'    fn {fn_snake}({", ".join(b_params)}){ret_blood} = "{sym}"')

        c_sig = f"{ret_c} {sym}({', '.join(c_params) if c_params else 'void'})"
        c_lines.append(f"{c_sig} {{")
        callee = f"g_zvk.pfn_{cname}" if (cname in INSTANCE_EXT_CMDS or cname in DEVICE_EXT_CMDS) else cname
        call_expr = f"{callee}({', '.join(c_call_args)})"
        if cname in INSTANCE_EXT_CMDS or cname in DEVICE_EXT_CMDS:
            if ret_c == "void":
                c_lines.append(f"    if (!{callee}) return;")
                c_lines.append(f"    {call_expr};")
            else:
                c_lines.append(f"    if (!{callee}) return ({ret_c})VK_ERROR_EXTENSION_NOT_PRESENT;")
                c_lines.append(f"    return ({ret_c}){call_expr};")
        else:
            if ret_c == "void":
                c_lines.append(f"    {call_expr};")
            else:
                c_lines.append(f"    return ({ret_c}){call_expr};")
        if cname.startswith("vkQueue"):
            last = c_lines.pop()
            c_lines.append("    pthread_mutex_lock(&g_queue_lock);")
            c_lines.append(last.replace(f"return ({ret_c})", "int32_t result = (int32_t)"))
            c_lines.append("    pthread_mutex_unlock(&g_queue_lock);")
            c_lines.append("    return result;")
        c_lines.append("}")
        c_lines.append("")

    raw_lines.append("}")
    (OUT_DIR / "src" / "raw.blood").write_text("\n".join(raw_lines) + "\n")
    (OUT_DIR / "csrc" / "vk_dispatch.c").write_text("\n".join(c_lines) + "\n")

    print(
        f"Generated vulkan_sys: {len(constants)} constants, {len(valid_structs)} structs, "
        f"{len(resolved_cmds)} commands -> {OUT_DIR}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
