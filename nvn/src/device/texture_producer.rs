//! The private texture queue owns its producer resources independently of
//! ordered graphics issue. Only its accepted Surface carries first-use work.
use super::aux_commands::Commands;
use crate::{
    Error, Preparation, Surface, TextureInfo,
    allocation::{Buffer, Span},
    context::Context,
    guest_layout::{Layout, TexDesc},
    surface::Image,
    tiling::{self, seed},
    timeline::Timeline,
    upload_arena::Uploads,
};
use ash::vk::{self, PipelineStageFlags2 as P};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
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

pub(crate) struct Seeds {
    pub(super) family: u32,
    pub(super) timeline: Arc<Timeline>,
    graphics: Arc<Timeline>,
    lane: Mutex<State>,
    transfers: AtomicBool,
}

#[derive(Default)]
struct State {
    closed: bool,
    active: Option<Lane>,
}

struct Lane {
    submitted: u64,
    commands: Commands,
    captures: Uploads,
    pending: VecDeque<Producer>,
    live_bytes: u64,
    idle_scratch: Vec<Arc<Buffer>>,
}

impl Seeds {
    pub(crate) fn new(ctx: &Arc<Context>, graphics: Arc<Timeline>) -> Result<Self, Error> {
        Ok(Self {
            family: ctx.renderer.texture_compute_family().unwrap_or(ctx.family),
            timeline: Timeline::new(ctx)?,
            graphics,
            lane: Default::default(),
            transfers: Default::default(),
        })
    }

    pub(super) fn has_transfers(&self) -> bool {
        self.transfers.load(Ordering::Acquire)
    }

    pub(super) fn retire(&self) -> Result<(), Error> {
        // Issue may release existing graphics products while an unrelated
        // producer is encoding. Producer admission also reclaims its slots.
        let mut state = match self.lane.try_lock() {
            Ok(state) => state,
            Err(TryLockError::WouldBlock) => return Ok(()),
            Err(TryLockError::Poisoned(_)) => return Err(Error::Invalid("texture producer lock")),
        };
        if let Some(lane) = &mut state.active {
            lane.retire(&self.timeline, self.family)?;
        }
        Ok(())
    }

    pub(super) fn close(&self) {
        let mut state = self.lane.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        if state.active.is_some()
            && let Err(e) = unsafe { self.timeline.ctx.renderer.drain_texture_queue() }
        {
            eprintln!("nvn: texture queue shutdown: {e:?}");
        }
    }

    pub(super) fn release_closed(&self) {
        let mut state = self.lane.lock().unwrap_or_else(|e| e.into_inner());
        debug_assert!(state.closed);
        state.active.take();
    }
}

impl Lane {
    fn new(ctx: &Arc<Context>, family: u32) -> Result<Self, Error> {
        eprintln!(
            "nvn: private texture producer family={family} graphics_family={}",
            ctx.family
        );
        Ok(Self {
            submitted: 0,
            commands: Commands::new(ctx, family)?,
            captures: Uploads::with_idle_limit(IDLE_CAPTURES),
            pending: Default::default(),
            live_bytes: 0,
            idle_scratch: Vec::new(),
        })
    }

    fn retire(&mut self, timeline: &Timeline, family: u32) -> Result<(), Error> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let done = timeline.completed()?;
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
                    family,
                ),
            );
        }
        Ok(())
    }

    fn produce(
        &mut self,
        info: TextureInfo,
        plan: seed::Plan,
        bytes: &[u8],
        tiling: &tiling::Cache,
        timeline: &Timeline,
        family: u32,
    ) -> Result<Option<Surface>, Error> {
        let padded = bytes.len().next_multiple_of(4);
        let need = if plan.scratch != 0 {
            plan.scratch.next_power_of_two().max(64 << 10)
        } else {
            0
        };
        if self.pending.len() == SLOTS || self.live_bytes + need + padded as u64 > LIVE_BYTES {
            self.retire(timeline, family)?;
            if self.pending.len() == SLOTS || self.live_bytes + need + padded as u64 > LIVE_BYTES {
                decline("busy");
                return Ok(None);
            }
        }
        let ctx = &timeline.ctx;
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
            .record(|cmd| plan.record(cmd, &image, &raw, detile, family))?;
        let commands = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
        let signals = [vk::SemaphoreSubmitInfo::default()
            .semaphore(timeline.semaphore)
            .value(value)
            .stage_mask(P::ALL_COMMANDS)];
        let submit = [vk::SubmitInfo2::default()
            .command_buffer_infos(&commands)
            .signal_semaphore_infos(&signals)];
        let result = unsafe { ctx.renderer.submit_texture(&submit) };
        if let Err(error) = result {
            if error == vk::Result::ERROR_DEVICE_LOST {
                self.live_bytes += raw.len + need;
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
            return timeline.track(Err(error.into()));
        }
        self.submitted = value;
        self.live_bytes += raw.len + need;
        image.0.seed.store(
            if family != ctx.family {
                value
            } else {
                u64::MAX
            },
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
                family,
                bytes.len(),
                plan.scratch,
                self.pending.len(),
                self.live_bytes,
            ),
        );
        Ok(Some(image))
    }
}

impl Preparation {
    /// Only complete, private images may use this lane. A decline has not
    /// accepted a producer and leaves the original packed input available.
    pub fn create_tiled_seed(
        &self,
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
            self.0.ctx.caps.core.texture_compression_astc_ldr != 0,
        )? {
            Ok(plan) => plan,
            Err(reason) => {
                decline(reason);
                return Ok(None);
            }
        };
        let seeds = &self.0.seeds;
        seeds.graphics.check_alive()?;
        let mut state = seeds
            .lane
            .lock()
            .map_err(|_| Error::Invalid("texture producer lock"))?;
        if state.closed {
            return Err(Error::Invalid("texture producer has shut down"));
        }
        seeds.timeline.check_alive()?;
        if state.active.is_none() {
            state.active = Some(Lane::new(&self.0.ctx, seeds.family)?);
        }
        let lane = state.active.as_mut().unwrap();
        let surface = seeds.graphics.track(lane.produce(
            info,
            plan,
            bytes,
            &self.0.tiling,
            &seeds.timeline,
            seeds.family,
        ))?;
        if seeds.family != self.0.ctx.family && surface.is_some() {
            seeds.transfers.store(true, Ordering::Release);
        }
        Ok(surface)
    }
}

fn decline(reason: &'static str) {
    platform::frame_trace::event("nvn_texture_lane_decline", format_args!("reason={reason}"));
}
