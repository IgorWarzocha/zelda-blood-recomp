//! An independent renderer owner borrows the device, never the guest command pool.
use super::*;
use crate::gpu::game::{frame_timing, graphics, submission};
use std::{collections::HashMap, sync::Arc};

impl GameRenderer {
    pub(in crate::gpu::game::present::host) fn presentation_renderer(
        &mut self,
    ) -> Result<Self, Error> {
        let device = &self.logical.device;
        let command_pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(self.logical.family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )
        }
        .map_err(|_| Error::Memory)?;
        let timeline = match crate::gpu::fence::Timeline::create(device) {
            Ok(timeline) => Arc::new(timeline),
            Err(error) => {
                unsafe { device.destroy_command_pool(command_pool, None) };
                return Err(error);
            }
        };
        let surface = self.lifetime.exchange_surface(vk::SurfaceKHR::null());
        let lifetime = Arc::new(submission::DeviceLifetime::presentation_peer(
            self.lifetime.clone(),
            timeline.clone(),
            surface,
        ));
        let surface_factory = std::mem::replace(&mut self.surface_factory, Box::new(|_| 0));
        self.surface = vk::SurfaceKHR::null();
        eprintln!(
            "vk: independent host presentation owner={} guest_owner={} separate_queue={}; retained real guest pixels, own command pool/timeline, host redraws do not complete guest work",
            lifetime.owner,
            self.lifetime.owner,
            self.logical.host_queue != self.queue,
        );
        Ok(Self {
            loaded: self.loaded.clone(),
            adapter: self.adapter.clone(),
            logical: self.logical.clone(),
            command_pool,
            queue: self.logical.host_queue,
            timeline,
            memory_budget: Default::default(),
            lifetime,
            buffers: HashMap::new(),
            cached_copy_sources: HashMap::new(),
            buffer_publications: HashMap::new(),
            programs: HashMap::new(),
            graphics: graphics::Graphics::default(),
            surface,
            surface_factory,
            surface_lost: false,
            next_surface_attempt: None,
            surface_loss_logs: 0,
            counters: Default::default(),
            counter_actions: Vec::new(),
            operation_profile: None,
            frame_timing: frame_timing::Timer::host_only(),
            preparation_workers: 1,
            submissions: Default::default(),
            dependencies: Default::default(),
            scene: None,
            host_presenter: None,
            external_dependency: None,
        })
    }
}
