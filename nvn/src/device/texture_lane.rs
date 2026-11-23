//! Graphics-side first use of virgin and privately initialized images.
use super::{Device, aux_commands::Commands};
use crate::{
    Error, Surface, context::Context, surface::PendingSeed, texture::initial::Initial, tiling::seed,
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::{
    collections::{HashSet, VecDeque},
    sync::atomic::Ordering,
};

#[derive(Default)]
pub(super) struct Acquire {
    virgin: Vec<Virgin>,
    transfers: Vec<Surface>,
    initial: Vec<Surface>,
    command: Option<vk::CommandBuffer>,
    wait: Option<vk::SemaphoreSubmitInfo<'static>>,
}

struct Virgin {
    surface: Surface,
    consumer_command: usize,
}

impl Acquire {
    fn commands(&self) -> impl Iterator<Item = vk::CommandBuffer> + '_ {
        self.command
            .into_iter()
            .chain(self.initial.iter().map(Surface::initial_command))
    }
}

#[derive(Default)]
pub(super) struct Consumers {
    graphics_commands: Option<Commands>,
    graphics: VecDeque<(u64, Acquire)>,
}

impl Consumers {
    pub(super) fn retire(&mut self, graphics: u64) -> Vec<(Initial, Surface)> {
        let mut retired = Vec::new();
        while self
            .graphics
            .front()
            .is_some_and(|(value, _)| *value <= graphics)
        {
            let (_, acquire) = self.graphics.pop_front().unwrap();
            if let Some(cmd) = acquire.command {
                self.graphics_commands.as_mut().unwrap().recycle(cmd);
            }
            retired.extend(acquire.initial.into_iter().map(|s| (s.take_initial(), s)));
        }
        retired
    }

    /// Only accepted native consumers of these exact Surface incarnations
    /// participate. No CPU observation of producer completion.
    fn acquire(
        &mut self,
        seeds: &super::texture_producer::Seeds,
        before: usize,
        surfaces: &[Surface],
        seen: &mut HashSet<u64>,
        virgin: &mut Vec<Virgin>,
    ) -> Result<Option<Acquire>, Error> {
        let mut wait = 0;
        let mut initial = Vec::new();
        let mut transfers = Vec::new();
        for surface in surfaces {
            let Some(value) = surface.pending_seed() else {
                continue;
            };
            if !seen.insert(surface.identity()) {
                continue;
            }
            match value {
                PendingSeed::Virgin => virgin.push(Virgin {
                    surface: surface.clone(),
                    consumer_command: before,
                }),
                PendingSeed::Initial => initial.push(surface.clone()),
                PendingSeed::Transfer(value) => {
                    wait = wait.max(value);
                    transfers.push(surface.clone());
                }
            }
        }
        if transfers.is_empty() {
            return Ok((!initial.is_empty()).then_some(Acquire {
                initial,
                ..Default::default()
            }));
        }
        let ctx = &seeds.timeline.ctx;
        debug_assert_ne!(seeds.family, ctx.family);
        let barriers = transfers
            .iter()
            .map(|s| {
                seed::handoff(s, seeds.family)
                    .dst_stage_mask(P::ALL_COMMANDS)
                    .dst_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)
            })
            .collect::<Vec<_>>();
        let encoded = transfers
            .iter()
            .filter_map(|s| {
                s.0.encoded.get().map(|plane| {
                    seed::encoded_handoff(s, plane, seeds.family)
                        .dst_stage_mask(P::ALL_COMMANDS)
                        .dst_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)
                })
            })
            .collect::<Vec<_>>();
        let command = self.record(ctx, |cmd| unsafe {
            ctx.vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default()
                    .image_memory_barriers(&barriers)
                    .buffer_memory_barriers(&encoded),
            );
        })?;
        // Without maintenance8 an exclusive ownership transfer is not in a
        // defined stage. The Vulkan spec requires ALL_COMMANDS on the wait.
        let wait = vk::SemaphoreSubmitInfo::default()
            .semaphore(seeds.timeline.semaphore)
            .value(wait)
            .stage_mask(P::ALL_COMMANDS);
        Ok(Some(Acquire {
            transfers,
            initial,
            command: Some(command),
            wait: Some(wait),
            ..Default::default()
        }))
    }

    fn record(
        &mut self,
        ctx: &std::sync::Arc<Context>,
        commands: impl FnOnce(vk::CommandBuffer),
    ) -> Result<vk::CommandBuffer, Error> {
        if self.graphics_commands.is_none() {
            self.graphics_commands = Some(Commands::new(ctx, ctx.family)?);
        }
        self.graphics_commands.as_mut().unwrap().record(|cmd| {
            commands(cmd);
            Ok(())
        })
    }

    fn virgin_preamble(&mut self, virgin: Vec<Virgin>) -> Result<Acquire, Error> {
        // These images have neither contents nor a foreign producer. Their
        // first layout may be established together before the selected body
        // without joining independent transfer or command dependencies.
        let ctx = &virgin[0].surface.0.ctx;
        let command = self.record(ctx, |cmd| {
            for image in &virgin {
                image.surface.0.barrier(
                    cmd,
                    true,
                    P::ALL_COMMANDS,
                    A::MEMORY_READ | A::MEMORY_WRITE,
                );
            }
        })?;
        Ok(Acquire {
            virgin,
            command: Some(command),
            ..Default::default()
        })
    }

    fn accept(&mut self, acquire: Acquire, graphics_value: u64) {
        if !acquire.virgin.is_empty() {
            platform::frame_trace::event(
                "nvn_texture_virgin_consumer",
                format_args!(
                    "images={} graphics_batch={graphics_value} placement=preamble",
                    acquire.virgin.len()
                ),
            );
            let trace_images = platform::frame_trace::event_enabled("nvn_texture_virgin_image");
            for Virgin {
                surface,
                consumer_command,
            } in &acquire.virgin
            {
                debug_assert!(matches!(surface.pending_seed(), Some(PendingSeed::Virgin)));
                if trace_images {
                    let info = surface.0.info;
                    platform::frame_trace::event(
                        "nvn_texture_virgin_image",
                        format_args!(
                            "graphics_batch={graphics_value} consumer_command={consumer_command} image={:x} format={} extent={:?} levels={} layers={} samples={} usage={:#x} prior_writer={:?}",
                            surface.identity(),
                            surface.0.format.as_raw(),
                            info.extent,
                            info.levels,
                            info.layers,
                            info.samples,
                            info.usage.as_raw(),
                            surface.last_write_value(),
                        ),
                    );
                }
                surface.0.seed.store(0, Ordering::Release);
            }
        }
        for surface in &acquire.transfers {
            let Some(PendingSeed::Transfer(producer)) = surface.pending_seed() else {
                unreachable!("accepted original texture transfer");
            };
            platform::frame_trace::event(
                "nvn_texture_lane_consumer",
                format_args!(
                    "producer={producer} image={:x} graphics_batch={graphics_value}",
                    surface.identity(),
                ),
            );
            surface.0.seed.store(u64::MAX, Ordering::Release);
        }
        for surface in &acquire.initial {
            platform::frame_trace::event(
                "nvn_texture_initial_consumer",
                format_args!(
                    "image={:x} graphics_batch={graphics_value}",
                    surface.identity()
                ),
            );
            surface.0.seed.store(u64::MAX, Ordering::Release);
        }
        self.graphics.push_back((graphics_value, acquire));
    }

    pub(super) fn cancel(&mut self, acquire: Acquire, lost: bool) {
        if lost {
            self.graphics.push_back((u64::MAX, acquire));
        } else if let Some(cmd) = acquire.command {
            self.graphics_commands.as_mut().unwrap().recycle(cmd);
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
        let mut result = Vec::new();
        let build = (|| {
            let mut seen = HashSet::new();
            let mut virgin = Vec::new();
            for (before, images) in groups {
                if let Some(acquire) =
                    lane.acquire(seeds, before, images, &mut seen, &mut virgin)?
                {
                    result.push((before, acquire));
                }
            }
            if !virgin.is_empty() {
                result.insert(0, (0, lane.virgin_preamble(virgin)?));
            }
            Ok(())
        })();
        if let Err(error) = build {
            for (_, acquire) in result {
                lane.cancel(acquire, false);
            }
            return Err(error);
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
        let commands_added = acquires
            .iter()
            .map(|(_, acquire)| acquire.initial.len() + usize::from(acquire.command.is_some()))
            .sum::<usize>();
        let mut commands = Vec::with_capacity(buffers.len() + commands_added);
        let mut waits = Vec::with_capacity(acquires.len() + usize::from(prior.is_some()));
        waits.extend(prior.map(|wait| (0, wait)));
        let mut previous = 0;
        let mut src = buffers.into_iter();
        for (before, acquire) in &acquires {
            commands.extend(src.by_ref().take(*before - previous));
            if let Some(wait) = acquire.wait {
                waits.push((commands.len(), wait));
            }
            commands.extend(
                acquire
                    .commands()
                    .map(|cmd| vk::CommandBufferSubmitInfo::default().command_buffer(cmd)),
            );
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
    /// Order this image's transition, initializer or cross-family acquire
    /// before its same-queue snapshot, just as a native Program would.
    pub(crate) fn acquire_present_seed(&mut self, surface: &Surface) -> Result<(), Error> {
        if surface.pending_seed().is_some() {
            let acquires =
                self.seed_acquires(std::iter::once((0, std::slice::from_ref(surface))))?;
            self.enqueue_seed_consumer(Vec::new(), acquires, None, false, false, Vec::new())?;
        }
        Ok(())
    }
}
