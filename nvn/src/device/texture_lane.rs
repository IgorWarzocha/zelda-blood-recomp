//! Graphics-side first use of privately initialized images.
use super::{Device, aux_commands::Commands};
use crate::{
    Error, Surface, TextureInfo,
    guest_layout::{Layout, TexDesc},
    tiling::seed,
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::{collections::VecDeque, sync::atomic::Ordering};

pub(super) struct Acquire {
    surfaces: Vec<Surface>,
    pub command: vk::CommandBuffer,
    pub wait: vk::SemaphoreSubmitInfo<'static>,
}

#[derive(Default)]
pub(super) struct Consumers {
    graphics_commands: Option<Commands>,
    graphics: VecDeque<(u64, Acquire)>,
}

impl Consumers {
    pub(super) fn retire(&mut self, graphics: u64) {
        while self
            .graphics
            .front()
            .is_some_and(|(value, _)| *value <= graphics)
        {
            let (_, acquire) = self.graphics.pop_front().unwrap();
            self.graphics_commands
                .as_mut()
                .unwrap()
                .recycle(acquire.command);
        }
    }

    /// Only accepted native consumers of these exact Surface incarnations
    /// participate. No CPU observation of producer completion.
    pub(super) fn acquire<'a>(
        &mut self,
        seeds: &super::texture_producer::Seeds,
        surfaces: impl Iterator<Item = &'a Surface>,
        seen: &mut std::collections::HashSet<u64>,
    ) -> Result<Option<Acquire>, Error> {
        let mut wait = 0;
        let surfaces: Vec<_> = surfaces
            .filter(|s| {
                if let Some(value) = s.pending_seed()
                    && seen.insert(s.identity())
                {
                    wait = wait.max(value);
                    true
                } else {
                    false
                }
            })
            .cloned()
            .collect();
        if surfaces.is_empty() {
            return Ok(None);
        }
        let ctx = &seeds.timeline.ctx;
        debug_assert_ne!(seeds.family, ctx.family);
        if self.graphics_commands.is_none() {
            self.graphics_commands = Some(Commands::new(ctx, ctx.family)?);
        }
        let barriers = surfaces
            .iter()
            .map(|s| {
                seed::handoff(s, seeds.family)
                    .dst_stage_mask(P::ALL_COMMANDS)
                    .dst_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)
            })
            .collect::<Vec<_>>();
        let command = self.graphics_commands.as_mut().unwrap().record(|cmd| {
            unsafe {
                ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().image_memory_barriers(&barriers),
                );
            }
            Ok(())
        })?;
        // Without maintenance8 an exclusive ownership transfer is not in a
        // defined stage. The Vulkan spec requires ALL_COMMANDS on the wait.
        let wait = vk::SemaphoreSubmitInfo::default()
            .semaphore(seeds.timeline.semaphore)
            .value(wait)
            .stage_mask(P::ALL_COMMANDS);
        Ok(Some(Acquire {
            surfaces,
            command,
            wait,
        }))
    }

    pub(super) fn accept(&mut self, acquire: Acquire, graphics_value: u64) {
        for surface in &acquire.surfaces {
            platform::frame_trace::event(
                "nvn_texture_lane_consumer",
                format_args!(
                    "producer={} image={:x} graphics_batch={graphics_value}",
                    surface.pending_seed().unwrap(),
                    surface.identity(),
                ),
            );
            surface.0.seed.store(u64::MAX, Ordering::Release);
        }
        self.graphics.push_back((graphics_value, acquire));
    }

    pub(super) fn cancel(&mut self, acquire: Acquire, lost: bool) {
        if lost {
            self.graphics.push_back((u64::MAX, acquire));
        } else {
            self.graphics_commands
                .as_mut()
                .unwrap()
                .recycle(acquire.command);
        }
    }
}

impl Device {
    pub(super) fn seed_acquires<'a>(
        &mut self,
        groups: impl Iterator<Item = (usize, &'a [Surface])>,
    ) -> Result<Vec<(usize, Acquire)>, Error> {
        let lane = &mut self.texture_consumers;
        let seeds = &self.preparation.0.seeds;
        if !seeds.has_transfers() {
            return Ok(Vec::new());
        }
        let mut result = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (before, images) in groups {
            match lane.acquire(seeds, images.iter(), &mut seen) {
                Ok(Some(acquire)) => result.push((before, acquire)),
                Ok(None) => {}
                Err(error) => {
                    for (_, acquire) in result {
                        lane.cancel(acquire, false);
                    }
                    return Err(error);
                }
            }
        }
        Ok(result)
    }

    pub(super) fn enqueue_seed_consumer(
        &mut self,
        buffers: Vec<vk::CommandBufferSubmitInfo<'static>>,
        acquires: Vec<(usize, Acquire)>,
        prior: Option<vk::SemaphoreSubmitInfo<'static>>,
        shaders: bool,
        timestamps: bool,
        diagnostics: Vec<crate::predicate::diagnostic::Item>,
    ) -> Result<crate::Submission, Error> {
        if acquires.is_empty() {
            let wait = prior.map(|wait| [(0, wait)]);
            return self.enqueue(
                std::borrow::Cow::Owned(buffers),
                wait.as_ref()
                    .map(|wait| wait.as_slice())
                    .unwrap_or_default(),
                shaders,
                timestamps,
                diagnostics,
            );
        }
        let mut commands = Vec::with_capacity(buffers.len() + acquires.len());
        let mut waits = Vec::with_capacity(acquires.len() + usize::from(prior.is_some()));
        waits.extend(prior.map(|wait| (0, wait)));
        let mut previous = 0;
        let mut src = buffers.into_iter();
        for (before, acquire) in &acquires {
            commands.extend(src.by_ref().take(*before - previous));
            waits.push((commands.len(), acquire.wait));
            commands.push(vk::CommandBufferSubmitInfo::default().command_buffer(acquire.command));
            previous = *before;
        }
        commands.extend(src);
        let result = self.enqueue(
            std::borrow::Cow::Owned(commands),
            &waits,
            shaders,
            timestamps,
            diagnostics,
        );
        let lane = &mut self.texture_consumers;
        for (_, acquire) in acquires {
            match &result {
                Ok(receipt) => lane.accept(acquire, receipt.value()),
                Err(e) => lane.cancel(
                    acquire,
                    matches!(e, Error::Vulkan(vk::Result::ERROR_DEVICE_LOST)),
                ),
            }
        }
        result
    }

    /// Present is recorded by the retained renderer outside NVN Programs.
    /// Order this exact cross-family acquire before its same-queue snapshot.
    pub(crate) fn acquire_present_seed(&mut self, surface: &Surface) -> Result<(), Error> {
        if surface.pending_seed().is_some()
            && let Some(acquire) = self.texture_consumers.acquire(
                &self.preparation.0.seeds,
                std::iter::once(surface),
                &mut Default::default(),
            )?
        {
            self.enqueue_seed_consumer(
                Vec::new(),
                vec![(0, acquire)],
                None,
                false,
                false,
                Vec::new(),
            )?;
        }
        Ok(())
    }

    pub fn create_tiled_seed(
        &mut self,
        info: TextureInfo,
        desc: &TexDesc,
        geom: &Layout,
        bytes: &[u8],
    ) -> Result<Option<Surface>, Error> {
        self.faults.status()?;
        self.preparation.create_tiled_seed(info, desc, geom, bytes)
    }
}
