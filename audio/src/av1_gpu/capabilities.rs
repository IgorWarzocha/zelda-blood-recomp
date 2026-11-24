// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
use super::*;
/// What the device's AV1 Main 8-bit 4:2:0 decoding supports.
#[derive(Clone, Copy, Debug)]
pub struct Av1Capabilities {
    pub min_extent: vk::Extent2D,
    pub max_extent: vk::Extent2D,
    pub max_dpb_slots: u32,
    pub max_active_references: u32,
    pub bitstream_size_alignment: u64,
    pub picture_access_granularity: vk::Extent2D,
    /// Decoded pictures may be written straight into the DPB image
    /// (`DPB_AND_OUTPUT_COINCIDE`).
    pub coincide: bool,
    /// Decoded pictures may be written to an image apart from the DPB
    /// (`DPB_AND_OUTPUT_DISTINCT`).
    pub distinct: bool,
    /// StdVideoAV1Level.
    pub max_level: u32,
    /// DPB pictures may be separate images
    /// (`VK_VIDEO_CAPABILITY_SEPARATE_REFERENCE_IMAGES_BIT_KHR`).
    pub separate_images: bool,
    pub std_header_version: vk::ExtensionProperties,
}

/// The pixel format and image flags the driver wants for an image used as
/// `usage` in this profile.
#[derive(Clone, Copy, Debug)]
pub struct PictureFormat {
    pub format: vk::Format,
    pub create_flags: vk::ImageCreateFlags,
    pub tiling: vk::ImageTiling,
    pub usage: vk::ImageUsageFlags,
}

/// AV1 Main profile, 8-bit 4:2:0, without film grain synthesis: the
/// movies carry none.
pub(super) fn with_profile<R>(f: impl FnOnce(&vk::VideoProfileInfoKHR) -> R) -> R {
    let mut av1 = vk::VideoDecodeAV1ProfileInfoKHR::default()
        .std_profile(vk::native::StdVideoAV1Profile_STD_VIDEO_AV1_PROFILE_MAIN)
        .film_grain_support(false);
    let profile = vk::VideoProfileInfoKHR::default()
        .video_codec_operation(vk::VideoCodecOperationFlagsKHR::DECODE_AV1)
        .chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
        .luma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8)
        .chroma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8)
        .push_next(&mut av1);
    f(&profile)
}

pub fn av1_capabilities(video: &VideoDevice) -> Result<Av1Capabilities, String> {
    with_profile(|profile| {
        let mut av1 = vk::VideoDecodeAV1CapabilitiesKHR::default();
        let mut decode = vk::VideoDecodeCapabilitiesKHR::default();
        let mut capabilities = vk::VideoCapabilitiesKHR::default()
            .push_next(&mut decode)
            .push_next(&mut av1);
        // SAFETY: a live physical device; the profile and the output chain
        // are valid for the call.
        unsafe {
            (video
                .video_instance
                .fp()
                .get_physical_device_video_capabilities_khr)(
                video.physical,
                profile,
                &mut capabilities,
            )
        }
        .result()
        .map_err(vk_error("AV1 decode capabilities"))?;
        let mut result = Av1Capabilities {
            min_extent: capabilities.min_coded_extent,
            max_extent: capabilities.max_coded_extent,
            max_dpb_slots: capabilities.max_dpb_slots,
            max_active_references: capabilities.max_active_reference_pictures,
            bitstream_size_alignment: capabilities.min_bitstream_buffer_size_alignment,
            picture_access_granularity: capabilities.picture_access_granularity,
            coincide: false,
            distinct: false,
            max_level: 0,
            separate_images: capabilities
                .flags
                .contains(vk::VideoCapabilityFlagsKHR::SEPARATE_REFERENCE_IMAGES),
            std_header_version: capabilities.std_header_version,
        };
        let flags = decode.flags;
        result.coincide =
            flags.contains(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_COINCIDE);
        result.distinct =
            flags.contains(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_DISTINCT);
        result.max_level = av1.max_level as u32;
        Ok(result)
    })
}

fn query_picture_formats(
    video: &VideoDevice,
    usage: vk::ImageUsageFlags,
) -> Result<Vec<PictureFormat>, vk::Result> {
    with_profile(|profile| {
        let profiles = [*profile];
        let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
        let info = vk::PhysicalDeviceVideoFormatInfoKHR::default()
            .image_usage(usage)
            .push_next(&mut list);
        let query = video
            .video_instance
            .fp()
            .get_physical_device_video_format_properties_khr;
        let mut count = 0;
        // SAFETY: a count query with a valid info chain.
        unsafe { query(video.physical, &info, &mut count, std::ptr::null_mut()) }.result()?;
        let mut properties = vec![vk::VideoFormatPropertiesKHR::default(); count as usize];
        // SAFETY: `properties` holds `count` entries.
        unsafe { query(video.physical, &info, &mut count, properties.as_mut_ptr()) }.result()?;
        properties.truncate(count as usize);
        Ok(properties
            .iter()
            .map(|property| PictureFormat {
                format: property.format,
                create_flags: property.image_create_flags,
                tiling: property.image_tiling,
                usage: property.image_usage_flags,
            })
            .collect())
    })
}

/// The formats the driver offers for pictures used as `usage`, best first.
pub fn picture_formats(
    video: &VideoDevice,
    usage: vk::ImageUsageFlags,
) -> Result<Vec<PictureFormat>, String> {
    query_picture_formats(video, usage).map_err(vk_error("AV1 picture formats"))
}

/// One frame to decode, as the parser describes it.
pub struct Av1Frame<'a> {
    /// The frame's OBUs (the frame header and its tile groups), placed in
    /// the bitstream buffer as given.
    pub bitstream: &'a [u8],
    /// Offsets into `bitstream`.
    pub frame_header_offset: u32,
    pub tile_offsets: &'a [u32],
    pub tile_sizes: &'a [u32],
    /// The frame's size (FrameWidth, FrameHeight: before superres upscaling
    /// the decoder applies itself).
    pub width: u32,
    pub height: u32,
    /// Its subordinate pointers must stay valid for the call.
    pub picture: &'a StdVideoDecodeAV1PictureInfo,
    /// The DPB slot each of LAST..ALTREF reads (-1: none).
    pub reference_name_slot_indices: [i32; 7],
    /// Every DPB slot `reference_name_slot_indices` names, with the
    /// reference information the parser keeps for it.
    pub references: &'a [(u32, StdVideoDecodeAV1ReferenceInfo)],
    /// The slot this picture is decoded into, and its reference information
    /// there. It becomes the picture later frames (and `read_nv12`) read.
    pub slot: u32,
    pub slot_info: StdVideoDecodeAV1ReferenceInfo,
}

/// DPB slots: AV1's eight reference frames and the picture being decoded.
pub const SLOTS: u32 = 9;

/// The planes of a picture in NV12 as the guest stores it: Y rows, then
/// interleaved UV rows, both `pitch` bytes apart.
pub fn nv12_size(height: u32, pitch: u32) -> usize {
    pitch as usize * (height as usize + height.div_ceil(2) as usize)
}

/// Images of one role in the session: references, or a distinct decode output.
#[derive(Clone, Copy)]
pub(super) struct PictureSet {
    pub format: PictureFormat,
    /// Usage the images are created with. For a coincident DPB this is the
    /// driver's reported set, which includes decode and transfer.
    pub usage: vk::ImageUsageFlags,
}

/// Coincident DPB when that image is readable NV12; otherwise a distinct
/// output image per slot (echora `0a555d792594`).
pub(super) struct PicturePlan {
    pub reference: PictureSet,
    pub output: Option<PictureSet>,
}

const NV12: vk::Format = vk::Format::G8_B8R8_2PLANE_420_UNORM;

fn pick_format(
    video: &VideoDevice,
    usage: vk::ImageUsageFlags,
    nv12: bool,
) -> Result<Option<PictureFormat>, String> {
    Ok(picture_formats(video, usage)?.into_iter().find(|format| {
        let ordinary = matches!(
            format.tiling,
            vk::ImageTiling::OPTIMAL | vk::ImageTiling::LINEAR
        );
        ordinary
            && format.usage.contains(usage)
            && (!nv12
                || (format.format == NV12
                    && format.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC)))
    }))
}

pub(super) fn picture_plan(
    video: &VideoDevice,
    capabilities: &Av1Capabilities,
) -> Result<PicturePlan, String> {
    let dpb = vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR;
    let dst = vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR;
    let copy = vk::ImageUsageFlags::TRANSFER_SRC;
    if capabilities.coincide {
        let combined = dpb | dst | copy;
        // Unsupported combined usage is a decline of the coincident plan.
        // A distinct readable NV12 output can still exist. Other Vulkan
        // errors are not that decline.
        match query_picture_formats(video, combined) {
            Ok(formats) => {
                if let Some(format) = formats
                    .into_iter()
                    .find(|format| format.format == NV12 && format.usage.contains(combined))
                {
                    return Ok(PicturePlan {
                        reference: PictureSet {
                            usage: format.usage,
                            format,
                        },
                        output: None,
                    });
                }
            }
            Err(vk::Result::ERROR_IMAGE_USAGE_NOT_SUPPORTED_KHR) => {}
            Err(error) => return Err(vk_error("AV1 picture formats")(error)),
        }
    }
    if capabilities.distinct
        && let (Some(reference), Some(output)) = (
            pick_format(video, dpb, false)?,
            pick_format(video, dst, true)?,
        )
    {
        return Ok(PicturePlan {
            reference: PictureSet {
                usage: dpb,
                format: reference,
            },
            output: Some(PictureSet {
                usage: dst | copy,
                format: output,
            }),
        });
    }
    Err("no readable NV12 AV1 output in the DPB or as a separate image".into())
}
