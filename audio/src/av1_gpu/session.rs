// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
use super::*;
impl Av1Decoder {
    /// A session for pictures up to `width` x `height`.
    pub fn new(video: Arc<VideoDevice>, width: u32, height: u32) -> Result<Self, String> {
        let capabilities = av1_capabilities(&video)?;
        if !capabilities.coincide {
            return Err("the device cannot decode into its DPB (DPB_AND_OUTPUT_COINCIDE)".into());
        }
        if capabilities.max_dpb_slots < SLOTS || capabilities.max_active_references < 7 {
            return Err(format!(
                "the device keeps {} DPB slots and {} references; AV1 needs {SLOTS} and 7",
                capabilities.max_dpb_slots, capabilities.max_active_references
            ));
        }
        let granularity = capabilities.picture_access_granularity;
        let extent = vk::Extent2D {
            width: width
                .max(capabilities.min_extent.width)
                .next_multiple_of(granularity.width.max(1)),
            height: height
                .max(capabilities.min_extent.height)
                .next_multiple_of(granularity.height.max(1)),
        };
        let max = capabilities.max_extent;
        if extent.width > max.width || extent.height > max.height {
            return Err(format!(
                "{width}x{height} exceeds the decoder's {}x{}",
                max.width, max.height
            ));
        }
        let usage = vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR
            | vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR
            | vk::ImageUsageFlags::TRANSFER_SRC;
        let format = *picture_formats(&video, usage)?
            .iter()
            .find(|format| format.format == vk::Format::G8_B8R8_2PLANE_420_UNORM)
            .ok_or("no NV12 picture format decodes AV1 into a readable DPB")?;
        let mut decoder = Self {
            extent,
            session: vk::VideoSessionKHR::null(),
            session_memory: Vec::new(),
            parameters: vk::VideoSessionParametersKHR::null(),
            pictures: Vec::new(),
            bitstream: Mapped::NONE,
            size_alignment: capabilities.bitstream_size_alignment.max(1),
            readback: Mapped::NONE,
            decode_pool: vk::CommandPool::null(),
            transfer_pool: vk::CommandPool::null(),
            decode_command: vk::CommandBuffer::null(),
            transfer_command: vk::CommandBuffer::null(),
            fence: vk::Fence::null(),
            semaphore: vk::Semaphore::null(),
            submitted: false,
            fresh: true,
            decoded: [None; SLOTS as usize],
            video,
        };
        decoder.create(format, &capabilities)?;
        Ok(decoder)
    }

    /// Creates the session and its resources (`Drop` releases whatever was
    /// made if this fails part way).
    fn create(
        &mut self,
        format: PictureFormat,
        capabilities: &Av1Capabilities,
    ) -> Result<(), String> {
        let video = self.video.clone();
        let device = &video.device;
        let functions = video.video.fp();
        self.session = with_profile(|profile| {
            let info = vk::VideoSessionCreateInfoKHR::default()
                .queue_family_index(video.decode_family)
                .video_profile(profile)
                .picture_format(format.format)
                .max_coded_extent(self.extent)
                .reference_picture_format(format.format)
                .max_dpb_slots(SLOTS)
                .max_active_reference_pictures(7)
                .std_header_version(&capabilities.std_header_version);
            let mut session = vk::VideoSessionKHR::null();
            // SAFETY: valid create info; destroyed in Drop.
            unsafe {
                (functions.create_video_session_khr)(
                    device.handle(),
                    &info,
                    std::ptr::null(),
                    &mut session,
                )
            }
            .result_with_success(session)
        })
        .map_err(vk_error("vkCreateVideoSessionKHR"))?;

        let mut count = 0;
        // SAFETY: a count query on a live session.
        unsafe {
            (functions.get_video_session_memory_requirements_khr)(
                device.handle(),
                self.session,
                &mut count,
                std::ptr::null_mut(),
            )
        }
        .result()
        .map_err(vk_error("vkGetVideoSessionMemoryRequirementsKHR"))?;
        let mut requirements =
            vec![vk::VideoSessionMemoryRequirementsKHR::default(); count as usize];
        // SAFETY: `requirements` holds `count` entries.
        unsafe {
            (functions.get_video_session_memory_requirements_khr)(
                device.handle(),
                self.session,
                &mut count,
                requirements.as_mut_ptr(),
            )
        }
        .result()
        .map_err(vk_error("vkGetVideoSessionMemoryRequirementsKHR"))?;
        let mut binds = Vec::new();
        for requirement in &requirements[..count as usize] {
            let memory = video.allocate_local(requirement.memory_requirements)?;
            self.session_memory.push(memory);
            binds.push(
                vk::BindVideoSessionMemoryInfoKHR::default()
                    .memory_bind_index(requirement.memory_bind_index)
                    .memory(memory)
                    .memory_size(requirement.memory_requirements.size),
            );
        }
        // SAFETY: each bind names fresh memory of the size asked for.
        unsafe {
            (functions.bind_video_session_memory_khr)(
                device.handle(),
                self.session,
                binds.len() as u32,
                binds.as_ptr(),
            )
        }
        .result()
        .map_err(vk_error("vkBindVideoSessionMemoryKHR"))?;

        // The DPB: an image per slot (separate reference images), also read
        // back by the copy queue. One array image would do on paper, but
        // RADV reads and writes a picture's chroma plane in array layers
        // past the first at the wrong place.
        if !capabilities.separate_images {
            return Err("the device keeps DPB pictures only in one image".into());
        }
        let families = [video.decode_family, video.transfer_family];
        let concurrent = families[0] != families[1];
        for _ in 0..SLOTS {
            let mut picture = DpbPicture::NONE;
            let created = with_profile(|profile| {
                let profiles = [*profile];
                let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
                let mut info = vk::ImageCreateInfo::default()
                    .flags(format.create_flags)
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(format.format)
                    .extent(vk::Extent3D {
                        width: self.extent.width,
                        height: self.extent.height,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(format.tiling)
                    .usage(
                        vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR
                            | vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR
                            | vk::ImageUsageFlags::TRANSFER_SRC,
                    )
                    .initial_layout(vk::ImageLayout::UNDEFINED)
                    .push_next(&mut list);
                if concurrent {
                    info = info
                        .sharing_mode(vk::SharingMode::CONCURRENT)
                        .queue_family_indices(&families);
                }
                // SAFETY: valid create info; destroyed in Drop.
                unsafe { device.create_image(&info, None) }
            });
            // Kept before anything can fail, so Drop releases it.
            let image = created.map_err(vk_error("vkCreateImage (DPB)"))?;
            picture.image = image;
            self.pictures.push(picture);
            let picture = self.pictures.last_mut().ok_or("no DPB picture")?;
            // SAFETY: a live image.
            let requirements = unsafe { device.get_image_memory_requirements(image) };
            picture.memory = video.allocate_local(requirements)?;
            // SAFETY: fresh memory of the size the image asks for.
            unsafe { device.bind_image_memory(image, picture.memory, 0) }
                .map_err(vk_error("vkBindImageMemory (DPB)"))?;
            let mut view_usage = vk::ImageViewUsageCreateInfo::default().usage(
                vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR
                    | vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR,
            );
            let info = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(format.format)
                .subresource_range(color_layers(0, 1))
                .push_next(&mut view_usage);
            // SAFETY: valid create info; destroyed in Drop.
            picture.view = unsafe { device.create_image_view(&info, None) }
                .map_err(vk_error("vkCreateImageView (DPB)"))?;
        }

        self.readback = Mapped::new(
            &video,
            nv12_size(self.extent.height, self.extent.width.next_multiple_of(2)) as u64,
            vk::BufferUsageFlags::TRANSFER_DST,
            true,
        )?;

        for (family, pool, command) in [
            (
                video.decode_family,
                &mut self.decode_pool,
                &mut self.decode_command,
            ),
            (
                video.transfer_family,
                &mut self.transfer_pool,
                &mut self.transfer_command,
            ),
        ] {
            let info = vk::CommandPoolCreateInfo::default()
                .queue_family_index(family)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
            // SAFETY: valid create info; destroyed in Drop.
            *pool = unsafe { device.create_command_pool(&info, None) }
                .map_err(vk_error("vkCreateCommandPool (video)"))?;
            let info = vk::CommandBufferAllocateInfo::default()
                .command_pool(*pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1);
            // SAFETY: a live pool.
            *command = unsafe { device.allocate_command_buffers(&info) }
                .map_err(vk_error("vkAllocateCommandBuffers (video)"))?[0];
        }
        // SAFETY: valid create info; destroyed in Drop.
        self.fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }
            .map_err(vk_error("vkCreateFence (video)"))?;
        self.semaphore =
            unsafe { device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }
                .map_err(vk_error("vkCreateSemaphore (video)"))?;
        Ok(())
    }

    /// Starts decoding a coded video sequence: its sequence header becomes
    /// the session parameters for the frames that follow. Pointers inside
    /// `header` need only be valid for the call.
    pub fn set_sequence(&mut self, header: &StdVideoAV1SequenceHeader) -> Result<(), String> {
        let device = &self.video.device;
        let functions = self.video.video.fp();
        let mut av1 =
            vk::VideoDecodeAV1SessionParametersCreateInfoKHR::default().std_sequence_header(header);
        let info = vk::VideoSessionParametersCreateInfoKHR::default()
            .video_session(self.session)
            .push_next(&mut av1);
        let mut parameters = vk::VideoSessionParametersKHR::null();
        // SAFETY: valid create info on a live session.
        unsafe {
            (functions.create_video_session_parameters_khr)(
                device.handle(),
                &info,
                std::ptr::null(),
                &mut parameters,
            )
        }
        .result()
        .map_err(vk_error("vkCreateVideoSessionParametersKHR"))?;
        if self.parameters != vk::VideoSessionParametersKHR::null() {
            // SAFETY: no decode using the old parameters is pending.
            unsafe {
                (functions.destroy_video_session_parameters_khr)(
                    device.handle(),
                    self.parameters,
                    std::ptr::null(),
                )
            };
        }
        self.parameters = parameters;
        Ok(())
    }
}
