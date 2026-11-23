//! Private whole-seed producers and their first graphics consumers.
use super::{Device, aux_commands::Commands};
use crate::{
    Error, Surface, TextureInfo,
    allocation::{Buffer, Span},
    context::Context,
    guest_layout::{Layout, TexDesc},
    surface::Image,
    tiling::{self, seed},
    timeline::Timeline,
    upload_arena::Uploads,
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::{
    collections::VecDeque,
    sync::{Arc, atomic::Ordering},
};

const SLOTS: usize = 16;
// Live sources and scratch are separately owned from images. A slot must
// cover both; no reuse or host wait while its device command is in flight.
const LIVE_BYTES: u64 = 128 << 20;
const IDLE_SCRATCH: u64 = 32 << 20;
const IDLE_CAPTURES: u64 = 16 << 20;

struct Producer {
    value: u64,
    cmd: vk::CommandBuffer,
    image: Surface,
    raw: Span,
    scratch: Option<Arc<Buffer>>,
}

impl Producer {
    fn bytes(&self) -> u64 {
        self.raw.len + self.scratch.as_ref().map_or(0, |buffer| buffer.size)
    }
}

pub(super) struct Acquire {
    surfaces: Vec<Surface>,
    pub command: vk::CommandBuffer,
    pub wait: vk::SemaphoreSubmitInfo<'static>,
}

pub(super) struct Lane {
    family: u32,
    timeline: Arc<Timeline>,
    submitted: u64,
    commands: Commands,
    captures: Uploads,
    pending: VecDeque<Producer>,
    live_bytes: u64,
    idle_scratch: Vec<Arc<Buffer>>,
    graphics_commands: Option<Commands>,
    graphics: VecDeque<(u64, Acquire)>,
}

impl Lane {
    fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
        let family = ctx.renderer.texture_compute_family().unwrap_or(ctx.family);
        eprintln!(
            "nvn: private texture producer family={family} graphics_family={}",
            ctx.family
        );
        Ok(Self {
            family,
            timeline: Timeline::new(ctx)?,
            submitted: 0,
            commands: Commands::new(ctx, family)?,
            captures: Uploads::with_idle_limit(IDLE_CAPTURES),
            pending: Default::default(),
            live_bytes: 0,
            idle_scratch: Vec::new(),
            graphics_commands: None,
            graphics: Default::default(),
        })
    }

    fn separate(&self) -> bool {
        self.family != self.timeline.ctx.family
    }

    fn retire_producers(&mut self) -> Result<(), Error> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let done = self.timeline.completed()?;
        while self.pending.front().is_some_and(|job| job.value <= done) {
            let job = self.pending.pop_front().unwrap();
            self.live_bytes -= job.bytes();
            if let Some(scratch) = job.scratch {
                let idle = self
                    .idle_scratch
                    .iter()
                    .map(|buffer| buffer.size)
                    .sum::<u64>();
                if idle + scratch.size <= IDLE_SCRATCH {
                    self.idle_scratch.push(scratch);
                }
            }
            self.commands.recycle(job.cmd);
            platform::frame_trace::event(
                "nvn_texture_lane_done",
                format_args!(
                    "producer={} image={:x} family={}",
                    job.value,
                    job.image.identity(),
                    self.family,
                ),
            );
        }
        Ok(())
    }

    pub(super) fn retire(&mut self, graphics: u64) -> Result<(), Error> {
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
        self.retire_producers()
    }

    fn produce(
        &mut self,
        info: TextureInfo,
        plan: seed::Plan,
        bytes: &[u8],
        tiling: &tiling::Cache,
    ) -> Result<Option<Surface>, Error> {
        let padded = bytes.len().next_multiple_of(4);
        let need = if plan.scratch != 0 {
            plan.scratch.next_power_of_two().max(64 << 10)
        } else {
            0
        };
        if self.pending.len() == SLOTS || self.live_bytes + need + padded as u64 > LIVE_BYTES {
            self.retire_producers()?;
            if self.pending.len() == SLOTS || self.live_bytes + need + padded as u64 > LIVE_BYTES {
                decline("busy");
                return Ok(None);
            }
        }
        let ctx = &self.timeline.ctx;
        let value = self
            .submitted
            .checked_add(1)
            .filter(|v| *v < u64::MAX)
            .ok_or(Error::Invalid("texture producer timeline exhausted"))?;
        let image = Image::allocate(ctx, info)?;
        let raw = self.captures.fill(
            ctx,
            padded,
            |e| e,
            |out| {
                let (data, tail) = out.split_at_mut(bytes.len());
                data.write_copy_of_slice(bytes);
                tail.write_copy_of_slice(&[0; 3][..tail.len()]);
                // Every byte including the final shader word's padding was written.
                Ok(unsafe { out.assume_init_ref() })
            },
        )?;
        let (scratch, kernel) = if need != 0 {
            let scratch = match self.idle_scratch.iter().position(|b| b.size == need) {
                Some(index) => self.idle_scratch.swap_remove(index),
                None => Buffer::new(ctx, need, false)?,
            };
            (Some(scratch), Some(tiling.kernel(ctx)?))
        } else {
            (None, None)
        };
        let detile = scratch.as_deref().zip(kernel.as_deref());
        let cmd = self
            .commands
            .record(|cmd| plan.record(cmd, &image, &raw, detile, self.family))?;
        let commands = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
        let signals = [vk::SemaphoreSubmitInfo::default()
            .semaphore(self.timeline.semaphore)
            .value(value)
            .stage_mask(P::ALL_COMMANDS)];
        let submit = [vk::SubmitInfo2::default()
            .command_buffer_infos(&commands)
            .signal_semaphore_infos(&signals)];
        let result = unsafe { ctx.renderer.submit_texture(&submit) };
        if let Err(error) = result {
            if error == vk::Result::ERROR_DEVICE_LOST {
                self.pending.push_back(Producer {
                    value: u64::MAX,
                    cmd,
                    image,
                    raw,
                    scratch,
                });
            } else {
                self.commands.recycle(cmd);
            }
            return self.timeline.track(Err(error.into()));
        }
        self.submitted = value;
        self.live_bytes += raw.len + need;
        image.0.seed.store(
            if self.separate() { value } else { u64::MAX },
            Ordering::Release,
        );
        self.pending.push_back(Producer {
            value,
            cmd,
            image: image.clone(),
            raw,
            scratch,
        });
        platform::frame_trace::event(
            "nvn_texture_lane_producer",
            format_args!(
                "producer={value} image={:x} family={} packed_bytes={} dense_scratch={} slots={} live_bytes={}",
                image.identity(),
                self.family,
                bytes.len(),
                plan.scratch,
                self.pending.len(),
                self.live_bytes,
            ),
        );
        Ok(Some(image))
    }

    /// Only accepted native consumers of these exact Surface incarnations
    /// participate. No CPU observation of producer completion.
    pub(super) fn acquire<'a>(
        &mut self,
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
        debug_assert!(self.separate());
        let ctx = &self.timeline.ctx;
        if self.graphics_commands.is_none() {
            self.graphics_commands = Some(Commands::new(ctx, ctx.family)?);
        }
        let barriers = surfaces
            .iter()
            .map(|s| {
                seed::handoff(s, self.family)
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
            .semaphore(self.timeline.semaphore)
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
        let Some(lane) = self.texture_lane.as_mut() else {
            return Ok(Vec::new());
        };
        let mut result = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (before, images) in groups {
            match lane.acquire(images.iter(), &mut seen) {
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
        diagnostics: Vec<Arc<crate::predicate::diagnostic::Snapshot>>,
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
        let lane = self.texture_lane.as_mut().unwrap();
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
        if surface.pending_seed().is_some() {
            let lane = self
                .texture_lane
                .as_mut()
                .expect("original texture producer");
            if let Some(acquire) =
                lane.acquire(std::iter::once(surface), &mut Default::default())?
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
        }
        Ok(())
    }

    /// Accept a private complete conversion before returning a Surface. The
    /// captured source allocation and producer are never guest raw authority.
    pub fn create_tiled_seed(
        &mut self,
        info: TextureInfo,
        desc: &TexDesc,
        geom: &Layout,
        bytes: &[u8],
    ) -> Result<Option<Surface>, Error> {
        let plan = match seed::Plan::admit(
            info,
            desc,
            geom,
            bytes.len(),
            self.ctx.caps.core.texture_compression_astc_ldr != 0,
        )? {
            Ok(plan) => plan,
            Err(reason) => {
                decline(reason);
                return Ok(None);
            }
        };
        self.timeline.check_alive()?;
        self.faults.status()?;
        if self.texture_lane.is_none() {
            self.texture_lane = Some(Lane::new(&self.ctx)?);
        }
        let lane = self.texture_lane.as_mut().unwrap();
        self.timeline
            .track(lane.produce(info, plan, bytes, &self.preparation.0.tiling))
    }
}

fn decline(reason: &'static str) {
    platform::frame_trace::event("nvn_texture_lane_decline", format_args!("reason={reason}"));
}
