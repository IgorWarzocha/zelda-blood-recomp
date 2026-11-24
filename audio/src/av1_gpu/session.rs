// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
use super::*;
impl Av1Decoder {
    /// A session for pictures up to `width` x `height`.
    pub fn new(video: Arc<VideoDevice>, width: u32, height: u32) -> Result<Self, String> {
        let capabilities = av1_capabilities(&video)?;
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
        let plan = picture_plan(&video, &capabilities)?;
        let mut decoder = Self {
            extent,
            session: vk::VideoSessionKHR::null(),
            session_memory: Vec::new(),
            parameters: vk::VideoSessionParametersKHR::null(),
            pictures: Vec::new(),
            outputs: Vec::new(),
            decode_work: Vec::new(),
            decode_next: 0,
            size_alignment: capabilities.bitstream_size_alignment.max(1),
            readbacks: Vec::new(),
            decode_pool: vk::CommandPool::null(),
            transfer_pool: vk::CommandPool::null(),
            semaphore: vk::Semaphore::null(),
            submitted: 0,
            completed: Cell::new(0),
            timed_out: Cell::new(false),
            fresh: true,
            decoded: [None; SLOTS as usize],
            video,
        };
        decoder.create(&plan, &capabilities)?;
        Ok(decoder)
    }

    /// Creates the session and its resources (`Drop` releases whatever was
    /// made if this fails part way).
    fn create(&mut self, plan: &PicturePlan, capabilities: &Av1Capabilities) -> Result<(), String> {
        let video = self.video.clone();
        let device = &video.device;
        let functions = video.video.fp();
        self.session = with_profile(|profile| {
            let info = vk::VideoSessionCreateInfoKHR::default()
                .queue_family_index(video.decode_family)
                .video_profile(profile)
                .picture_format(
                    plan.output
                        .as_ref()
                        .map(|output| output.format.format)
                        .unwrap_or(plan.reference.format.format),
                )
                .max_coded_extent(self.extent)
                .reference_picture_format(plan.reference.format.format)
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

        // One image per slot. An array image would do on paper, but RADV
        // reads and writes a picture's chroma plane in array layers past the
        // first at the wrong place. A coincident DPB is also the transfer
        // source; a distinct output image is, and the references stay on the
        // decode queue.
        if !capabilities.separate_images {
            return Err("the device keeps DPB pictures only in one image".into());
        }
        self.append_pictures(plan.reference, false)?;
        if let Some(output) = plan.output {
            self.append_pictures(output, true)?;
        }

        self.create_work()?;
        Ok(())
    }

    /// Nine images of `set`. Each image is stored before the next fallible
    /// call so `Drop` releases a partial slot.
    fn append_pictures(&mut self, set: PictureSet, output: bool) -> Result<(), String> {
        let video = self.video.clone();
        let extent = self.extent;
        let device = video.device.clone();
        let families = [video.decode_family, video.transfer_family];
        let concurrent =
            families[0] != families[1] && set.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC);
        let view_usage_flags = set.usage
            & (vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR
                | vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR);
        for _ in 0..SLOTS {
            let created = with_profile(|profile| {
                let profiles = [*profile];
                let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
                let mut info = vk::ImageCreateInfo::default()
                    .flags(set.format.create_flags)
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(set.format.format)
                    .extent(vk::Extent3D {
                        width: extent.width,
                        height: extent.height,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(set.format.tiling)
                    .usage(set.usage)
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
            let image = created.map_err(vk_error("vkCreateImage (video picture)"))?;
            let pictures = if output {
                &mut self.outputs
            } else {
                &mut self.pictures
            };
            pictures.push(DpbPicture {
                image,
                ..DpbPicture::NONE
            });
            let picture = pictures.last_mut().ok_or("no video picture")?;
            // SAFETY: a live image.
            let requirements = unsafe { device.get_image_memory_requirements(image) };
            picture.memory = video.allocate_local(requirements)?;
            // SAFETY: fresh memory of the size the image asks for.
            unsafe { device.bind_image_memory(image, picture.memory, 0) }
                .map_err(vk_error("vkBindImageMemory (video picture)"))?;
            let mut view_usage = vk::ImageViewUsageCreateInfo::default().usage(view_usage_flags);
            let info = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(set.format.format)
                .subresource_range(color_layers(0, 1))
                .push_next(&mut view_usage);
            // SAFETY: valid create info; destroyed in Drop.
            picture.view = unsafe { device.create_image_view(&info, None) }
                .map_err(vk_error("vkCreateImageView (video picture)"))?;
        }
        Ok(())
    }

    /// Starts decoding a coded video sequence: its sequence header becomes
    /// the session parameters for the frames that follow. Pointers inside
    /// `header` need only be valid for the call.
    pub fn set_sequence(&mut self, header: &StdVideoAV1SequenceHeader) -> Result<(), String> {
        self.wait(self.submitted)?;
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
