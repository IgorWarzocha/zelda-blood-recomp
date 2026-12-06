//! Graphics-side first use of privately initialized images.
use super::{Device, aux_commands::Commands};
use crate::{Error, Surface, surface::PendingSeed, texture::initial::Initial, tiling::seed};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::{collections::VecDeque, sync::atomic::Ordering};

pub(super) struct Acquire {
    surfaces: Vec<Surface>,
    initial: Vec<Surface>,
    command: Option<vk::CommandBuffer>,
    wait: Option<vk::SemaphoreSubmitInfo<'static>>,
}

impl Acquire {
    pub(in crate::device) fn commands(&self) -> impl Iterator<Item = vk::CommandBuffer> + '_ {
        self.command
            .into_iter()
            .chain(self.initial.iter().map(Surface::initial_command))
    }

    pub(in crate::device) fn command_count(&self) -> usize {
        self.initial.len() + usize::from(self.command.is_some())
    }

    pub(in crate::device) fn wait(&self) -> Option<vk::SemaphoreSubmitInfo<'static>> {
        self.wait
    }
}

#[derive(Default)]
struct Inputs {
    surfaces: Vec<Surface>,
    initial: Vec<Surface>,
    wait: u64,
}

impl Inputs {
    fn transfer(&mut self, surface: &Surface, producer: u64) {
        self.surfaces.push(surface.clone());
        self.wait = self.wait.max(producer);
    }

    fn join_completed(&mut self, mut ready: Self) {
        debug_assert!(ready.initial.is_empty());
        self.surfaces.append(&mut ready.surfaces);
        self.wait = self.wait.max(ready.wait);
    }
}

pub(super) struct AcquirePlan {
    pub(in crate::device) entries: Vec<(usize, Acquire)>,
    pub(in crate::device) counts: Option<AcquireCounts>,
}

impl AcquirePlan {
    pub(in crate::device) fn single(acquire: Acquire) -> Self {
        Self {
            entries: vec![(0, acquire)],
            counts: None,
        }
    }
}

pub(in crate::device) struct AcquireCounts {
    completed: u64,
    ready_images: usize,
    original_acquires: usize,
    recorded_acquires: usize,
}

impl AcquireCounts {
    pub(in crate::device) fn trace(&self, batch: u64) {
        platform::frame_trace::event(
            "nvn_texture_acquire_plan",
            format_args!(
                "batch={batch} completed={} ready_images={} original_acquires={} recorded_acquires={}",
                self.completed, self.ready_images, self.original_acquires, self.recorded_acquires,
            ),
        );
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
            let (batch, acquire) = self.graphics.pop_front().unwrap();
            if let Some(cmd) = acquire.command {
                self.graphics_commands.as_mut().unwrap().recycle(cmd);
            }
            if platform::frame_trace::event_enabled("nvn_texture_consumer_done") {
                for (kind, images) in [
                    ("foreign-acquire", &acquire.surfaces),
                    ("initial", &acquire.initial),
                ] {
                    for image in images {
                        platform::frame_trace::event(
                            "nvn_texture_consumer_done",
                            format_args!(
                                "kind={kind} image={:x} graphics_batch={batch} completed={graphics}",
                                image.identity()
                            ),
                        );
                    }
                }
            }
            retired.extend(acquire.initial.into_iter().map(|s| (s.take_initial(), s)));
        }
        retired
    }

    /// Only accepted native consumers of these exact Surface incarnations
    /// participate. No CPU observation of producer completion.
    pub(super) fn acquire<'a>(
        &mut self,
        seeds: &super::texture_producer::Seeds,
        surfaces: impl Iterator<Item = &'a Surface>,
        seen: &mut std::collections::HashSet<u64>,
    ) -> Result<Option<Acquire>, Error> {
        let mut inputs = Inputs::default();
        for surface in surfaces {
            let Some(value) = surface.pending_seed() else {
                continue;
            };
            if !seen.insert(surface.identity()) {
                continue;
            }
            match value {
                PendingSeed::Initial => inputs.initial.push(surface.clone()),
                PendingSeed::Transfer(value) => inputs.transfer(surface, value),
            }
        }
        self.encode(seeds, inputs)
    }

    fn encode(
        &mut self,
        seeds: &super::texture_producer::Seeds,
        Inputs {
            surfaces: transfers,
            initial,
            wait,
        }: Inputs,
    ) -> Result<Option<Acquire>, Error> {
        if transfers.is_empty() {
            return Ok((!initial.is_empty()).then_some(Acquire {
                surfaces: transfers,
                initial,
                command: None,
                wait: None,
            }));
        }
        let ctx = &seeds.timeline.ctx;
        debug_assert_ne!(seeds.family, ctx.family);
        if self.graphics_commands.is_none() {
            self.graphics_commands = Some(Commands::new(ctx, ctx.family)?);
        }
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
        let command = self.graphics_commands.as_mut().unwrap().record(|cmd| {
            unsafe {
                ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default()
                        .image_memory_barriers(&barriers)
                        .buffer_memory_barriers(&encoded),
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
            surfaces: transfers,
            initial,
            command: Some(command),
            wait: Some(wait),
        }))
    }

    pub(super) fn accept(&mut self, acquire: Acquire, graphics_value: u64) {
        for surface in &acquire.surfaces {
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

    pub(in crate::device) fn seed_acquires<'a>(
        &mut self,
        seeds: &super::texture_producer::Seeds,
        groups: impl Iterator<Item = (usize, &'a [Surface])>,
    ) -> Result<AcquirePlan, Error> {
        // A physical observation proves these waits cannot hold up the
        // earlier cut. The wait itself and the matching acquire barriers
        // still establish Vulkan memory visibility and queue ownership.
        let completed = seeds.timeline.observed();
        let mut ready = Inputs::default();
        let mut ready_at = None;
        let mut plan = Vec::new();
        let mut original_waits = 0;
        let mut seen = std::collections::HashSet::new();
        for (at, images) in groups {
            let mut exact = Inputs::default();
            let mut ready_here = false;
            for image in images {
                let Some(seed) = image.pending_seed() else {
                    continue;
                };
                if !seen.insert(image.identity()) {
                    continue;
                }
                match seed {
                    PendingSeed::Initial => exact.initial.push(image.clone()),
                    PendingSeed::Transfer(value) if value <= completed => {
                        ready.transfer(image, value);
                        ready_here = true;
                    }
                    PendingSeed::Transfer(value) => exact.transfer(image, value),
                }
            }
            original_waits += usize::from(ready_here || exact.wait != 0);
            if ready_here && ready_at.is_none() {
                ready_at = Some(plan.len());
            } else if exact.initial.is_empty() && exact.wait == 0 {
                continue;
            }
            plan.push((at, exact));
        }
        let ready_images = ready.surfaces.len();
        if let Some(index) = ready_at {
            plan[index].1.join_completed(ready);
        }
        let mut result = Vec::new();
        for (before, inputs) in plan {
            match self.encode(seeds, inputs) {
                Ok(Some(acquire)) => result.push((before, acquire)),
                Ok(None) => {}
                Err(error) => {
                    for (_, acquire) in result {
                        self.cancel(acquire, false);
                    }
                    return Err(error);
                }
            }
        }
        let counts = (original_waits != 0).then(|| AcquireCounts {
            completed,
            ready_images,
            original_acquires: original_waits,
            recorded_acquires: result.iter().filter(|(_, a)| a.command.is_some()).count(),
        });
        Ok(AcquirePlan {
            entries: result,
            counts,
        })
    }
}

impl Device {
    /// Present is recorded by the retained renderer outside NVN Programs.
    /// Order this image's initializer or cross-family acquire before its
    /// same-queue snapshot, just as a native Program would.
    pub(crate) fn acquire_present_seed(&mut self, surface: &Surface) -> Result<(), Error> {
        if surface.pending_seed().is_some() {
            let reserved_tail = self.reserve_timeline(1)?;
            let verdict_slot = std::sync::Arc::new(std::sync::OnceLock::new());
            self.submit_lane
                .acquire_present_seed(surface.clone(), reserved_tail, verdict_slot)?;
        }
        Ok(())
    }
}
