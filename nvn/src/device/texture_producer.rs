//! The private texture queue owns its producer resources independently of
//! ordered graphics issue. Only its accepted Surface carries first-use work.
mod source {
    //! Physical ownership of a producer's immutable packed bytes.
    use crate::{
        Error,
        allocation::{Buffer, Span},
        context::Context,
        tiling::capture,
        upload_arena::Uploads,
    };
    use std::{mem::MaybeUninit, sync::Arc};

    pub(super) const IDLE_CAPTURES: u64 = 16 << 20;

    pub(super) enum Input<'a> {
        Cpu(&'a [u8]),
        Captured(&'a Arc<capture::Packed>),
    }

    pub(super) enum Source {
        Copied(Span),
        Captured(Arc<capture::Packed>),
    }

    impl Input<'_> {
        pub(super) fn bytes(&self) -> usize {
            match self {
                Self::Cpu(bytes) => bytes.len(),
                Self::Captured(input) => input.bytes().len(),
            }
        }

        pub(super) fn source(
            self,
            ctx: &Arc<Context>,
            uploads: &Uploads,
        ) -> Result<(Source, &'static str), Error> {
            match self {
                Self::Cpu(bytes) => Ok((Source::Copied(copy(ctx, uploads, bytes)?), "copied")),
                Self::Captured(input) => Ok((Source::Captured(input.clone()), "mapped")),
            }
        }
    }

    impl Source {
        pub(super) fn span(&self) -> &Span {
            match self {
                Self::Copied(span) => span,
                Self::Captured(input) => input.span(),
            }
        }
    }

    fn copy(ctx: &Arc<Context>, uploads: &Uploads, bytes: &[u8]) -> Result<Span, Error> {
        let padded = bytes.len().next_multiple_of(4);
        let fill = |out: &mut [MaybeUninit<u8>]| {
            let (data, tail) = out.split_at_mut(bytes.len());
            data.write_copy_of_slice(bytes);
            // The shader's final word is initialized in full.
            tail.write_copy_of_slice(&[0; 3][..tail.len()]);
        };
        if padded as u64 <= IDLE_CAPTURES {
            return uploads.fill(
                ctx,
                padded,
                |e| e,
                |out| {
                    fill(out);
                    Ok(unsafe { out.assume_init_ref() })
                },
            );
        }
        // The arena's current page survives its last job. Large one-shot copies
        // instead own their backing only through physical producer completion.
        let mut buffer = Buffer::new(ctx, padded as u64, true)?;
        if !Buffer::fill_new(&mut buffer, |out| {
            fill(out);
            Ok(())
        })? {
            return Err(Error::Invalid("private texture copy is not mapped"));
        }
        Ok(Span {
            buffer,
            offset: 0,
            len: padded as u64,
        })
    }
}
use super::aux_commands::Commands;
use crate::{
    Error, Preparation, Surface, TextureInfo,
    allocation::Buffer,
    astc::Decoder,
    context::Context,
    guest_layout::{Layout, TexDesc},
    surface::Image,
    tiling::{self, PackedSeed, capture, seed},
    timeline::Timeline,
    upload_arena::Uploads,
};
use ash::vk::{self, PipelineStageFlags2 as P};
use source::{IDLE_CAPTURES, Input, Source};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, atomic::Ordering},
};

const BASE_SLOTS: usize = 16;
const SLOTS: usize = 2 * BASE_SLOTS;
// Bound admitted source, scratch and encoded-plane bytes until the command
// retires. Final images and later plane users own their storage separately.
const BASE_LIVE_BYTES: u64 = 128 << 20;
const LIVE_BYTES: u64 = 2 * BASE_LIVE_BYTES;
// Large strip jobs retain their original system-memory capture and bounded
// local scratch. Capture pages are also charged to the capture bank.
const LARGE_LIVE_BYTES: u64 = 640 << 20;
const SMALL_SCRATCH: u64 = 16 << 20;
const IDLE_SCRATCH: u64 = 32 << 20;

struct Producer {
    value: u64,
    cmd: vk::CommandBuffer,
    image: Surface,
    _raw: Source,
    scratch: Option<Arc<Buffer>>,
    bytes: u64,
}

pub(crate) struct Seeds {
    pub(crate) packed: capture::Bank,
    pub(super) family: u32,
    pub(super) timeline: Arc<Timeline>,
    graphics: Arc<Timeline>,
    lane: Mutex<State>,
}

#[derive(Default)]
struct State {
    closed: bool,
    active: Option<Lane>,
}

struct Lane {
    submitted: u64,
    last_sparse_bind_waited: u64,
    commands: Commands,
    captures: Uploads,
    astc: Decoder,
    pending: VecDeque<Producer>,
    live_bytes: u64,
    idle_scratch: Vec<Arc<Buffer>>,
}

impl Seeds {
    pub(crate) fn family(&self) -> u32 {
        self.family
    }

    pub(crate) fn timeline_semaphore(&self) -> vk::Semaphore {
        self.timeline.semaphore
    }

    pub(crate) fn new(ctx: &Arc<Context>, graphics: Arc<Timeline>) -> Result<Self, Error> {
        Ok(Self {
            packed: capture::Bank::default(),
            family: ctx.renderer.texture_compute_family().unwrap_or(ctx.family),
            timeline: Timeline::new(ctx)?,
            graphics,
            lane: Default::default(),
        })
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
            last_sparse_bind_waited: 0,
            commands: Commands::new(ctx, family)?,
            captures: Uploads::with_idle_limit(IDLE_CAPTURES),
            astc: Decoder::default(),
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
            self.live_bytes -= job.bytes;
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
        plan: &seed::Plan,
        input: Input<'_>,
        tiling: &tiling::Cache,
        timeline: &Timeline,
        family: u32,
    ) -> Result<Option<Surface>, Error> {
        let bytes = input.bytes();
        let padded = bytes.next_multiple_of(4);
        let need = if plan.scratch != 0 {
            plan.scratch.next_power_of_two().max(64 << 10)
        } else {
            0
        };
        let live = need + plan.encoded + padded as u64;
        if !self.pending.is_empty() {
            self.retire(timeline, family)?;
        }
        if let Some(reason) = self.busy(live) {
            platform::frame_trace::event(
                "nvn_texture_lane_decline",
                format_args!(
                    "reason={reason} packed_bytes={bytes} request={live} slots={} live_bytes={}",
                    self.pending.len(),
                    self.live_bytes
                ),
            );
            return Ok(None);
        }
        let ctx = &timeline.ctx;
        let idle_scratch = self.idle_scratch.iter().position(|b| b.size == need);
        // The GPU-written encoded plane outlives the job. Large detiles
        // also add a fresh local scratch allocation; neither can spend the
        // shared desktop's reserve. A normal small/reused scratch path is unchanged.
        let expanded = need > SMALL_SCRATCH
            || self.pending.len() >= BASE_SLOTS
            || self.live_bytes + live > BASE_LIVE_BYTES;
        let expansion = if expanded && idle_scratch.is_none() {
            need
        } else {
            0
        };
        let extra_local = plan.encoded + expansion;
        let mut archive = false;
        if extra_local != 0 {
            let (budget, host) = ctx.renderer.runtime_memory_headroom();
            let fits = |bytes| {
                bytes == 0
                    || budget.is_some_and(|[used, limit]| {
                        used.saturating_add(bytes) < limit.saturating_sub(limit / 5)
                    })
            };
            // The GPU writes and decodes these blocks. Growing system backing
            // during streaming can stall unrelated graphics submissions.
            let local = fits(extra_local);
            archive = !local
                && plan.encoded != 0
                && family != ctx.family
                && fits(expansion)
                && host.is_some_and(|bytes| bytes > (4 << 30) + plan.encoded);
            if !local && !archive {
                let reason = if plan.encoded != 0 {
                    "encoded-local-budget"
                } else {
                    "scratch-local-budget"
                };
                let [used, limit] = budget.unwrap_or_default();
                platform::frame_trace::event(
                    "nvn_texture_lane_decline",
                    format_args!(
                        "reason={reason} packed_bytes={bytes} local_request={extra_local} used={used} budget={limit}"
                    ),
                );
                return Ok(None);
            }
        }
        let value = self
            .submitted
            .checked_add(1)
            .filter(|v| *v < crate::surface::INLINE_SEED)
            .ok_or(Error::Invalid("texture producer timeline exhausted"))?;
        let image = match Image::allocate(ctx, info) {
            Ok(image) => image,
            Err(Error::Vulkan(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)) if expanded => {
                decline("image-local-allocation");
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let decode = if plan.encoded != 0 {
            match self.astc.device_seed(&image, plan.encoded_parts(), archive) {
                Ok(decode) => Some(decode),
                Err(Error::NoDevice(_) | Error::Vulkan(vk::Result::ERROR_OUT_OF_HOST_MEMORY))
                    if archive =>
                {
                    decline("encoded-archive-unavailable");
                    return Ok(None);
                }
                Err(Error::Vulkan(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)) => {
                    decline("encoded-local-allocation");
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        let scratch = if need != 0 {
            let scratch = match idle_scratch {
                Some(index) => self.idle_scratch.swap_remove(index),
                None => match Buffer::new(ctx, need, false) {
                    Ok(buffer) => buffer,
                    Err(Error::Vulkan(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY))
                        if expansion != 0 =>
                    {
                        decline("scratch-local-allocation");
                        return Ok(None);
                    }
                    Err(error) => return Err(error),
                },
            };
            Some(scratch)
        } else {
            None
        };
        let (raw, capture) = input.source(ctx, &self.captures)?;
        let kernel = (scratch.is_some() || decode.is_some())
            .then(|| tiling.kernel(ctx))
            .transpose()?;
        let detile = scratch.as_deref().zip(kernel.as_deref());
        let cmd = self.commands.record(|cmd| {
            if let Some(decode) = &decode {
                plan.record_astc(
                    cmd,
                    &image,
                    raw.span(),
                    kernel.as_deref().unwrap(),
                    decode,
                    family,
                );
                Ok(())
            } else {
                plan.record(cmd, &image, raw.span(), detile, family)
            }
        })?;
        let commands = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
        let sparse_wait = ctx
            .sparse_bind
            .latest()
            .filter(|&(_, val)| val > self.last_sparse_bind_waited);
        let mut waits = [vk::SemaphoreSubmitInfo::default()];
        let wait_count = if let Some((sem, val)) = sparse_wait {
            waits[0] = vk::SemaphoreSubmitInfo::default()
                .semaphore(sem)
                .value(val)
                .stage_mask(P::ALL_COMMANDS);
            1
        } else {
            0
        };
        let signals = [vk::SemaphoreSubmitInfo::default()
            .semaphore(timeline.semaphore)
            .value(value)
            .stage_mask(P::ALL_COMMANDS)];
        let submit = [vk::SubmitInfo2::default()
            .wait_semaphore_infos(&waits[..wait_count])
            .command_buffer_infos(&commands)
            .signal_semaphore_infos(&signals)];
        let result = unsafe { ctx.renderer.submit_texture(&submit) };
        if let Err(error) = result {
            if error == vk::Result::ERROR_DEVICE_LOST {
                self.live_bytes += live;
                self.pending.push_back(Producer {
                    value: u64::MAX,
                    cmd,
                    image,
                    _raw: raw,
                    scratch,
                    bytes: live,
                });
            } else {
                self.commands.recycle(cmd);
            }
            return timeline.track(Err(error.into()));
        }
        self.submitted = value;
        if let Some((_, val)) = sparse_wait {
            self.last_sparse_bind_waited = val;
        }
        self.live_bytes += live;
        image.0.seed.store(
            if family != ctx.family {
                value
            } else {
                u64::MAX
            },
            Ordering::Release,
        );
        // A private upload is not yet visible to a draw. Descriptor placement
        // queues the acquire; explicit image consumers acquire the surface
        // themselves. Keep the producer alive independently of either path.
        self.pending.push_back(Producer {
            value,
            cmd,
            image: image.clone(),
            _raw: raw,
            scratch,
            bytes: live,
        });
        platform::frame_trace::event(
            "nvn_texture_lane_producer",
            format_args!(
                "producer={value} image={:x} family={family} format={} packed_bytes={bytes} capture={capture} dense_bytes={} dense_scratch={} strips={} encoded_bytes={} encoded_archive={archive} slots={} live_bytes={}",
                image.identity(),
                info.format.as_raw(),
                plan.dense_bytes,
                plan.scratch,
                plan.strips(),
                plan.encoded,
                self.pending.len(),
                self.live_bytes,
            ),
        );
        Ok(Some(image))
    }

    fn busy(&self, request: u64) -> Option<&'static str> {
        let limit = if request > LIVE_BYTES || self.live_bytes > LIVE_BYTES {
            LARGE_LIVE_BYTES
        } else {
            LIVE_BYTES
        };
        if self.pending.len() >= SLOTS {
            Some("busy-slots")
        } else if self.live_bytes + request > limit {
            Some("busy-bytes")
        } else {
            None
        }
    }
}

impl Preparation {
    pub fn create_captured_texture_seed(
        &self,
        seed: &PackedSeed,
    ) -> Result<Option<Surface>, Error> {
        if !Arc::ptr_eq(self.context(), &seed.source.span().buffer.ctx) {
            return Err(Error::WrongDevice);
        }
        let Some(geometry) = &seed.geometry else {
            decline("graphics-linear");
            return Ok(None);
        };
        self.submit_tiled_seed(geometry, Input::Captured(&seed.source))
    }

    /// Only complete, private images may use this lane. A decline has not
    /// accepted a producer and leaves the original packed input available.
    pub fn create_tiled_seed(
        &self,
        info: TextureInfo,
        desc: &TexDesc,
        geom: &Layout,
        bytes: &[u8],
    ) -> Result<Option<Surface>, Error> {
        let geometry = match self.private_seed_geometry(info, desc, geom, bytes.len())? {
            Ok(geometry) => geometry,
            Err(reason) => {
                decline(reason);
                return Ok(None);
            }
        };
        self.submit_tiled_seed(&geometry, Input::Cpu(bytes))
    }

    pub(crate) fn private_seed_geometry(
        &self,
        info: TextureInfo,
        desc: &TexDesc,
        geom: &Layout,
        bytes: usize,
    ) -> Result<Result<seed::Geometry, &'static str>, Error> {
        let ctx = self.context();
        let geometry = seed::Geometry::admit(
            info,
            desc,
            geom,
            bytes,
            ctx.caps.core.texture_compression_astc_ldr != 0,
        )?;
        let Ok(geometry) = geometry else {
            return Ok(geometry);
        };
        let aspect = geometry.copy_aspect();
        if let Err(reason) = ctx.renderer.texture_copy_format(info.format, aspect) {
            platform::frame_trace::event(
                "nvn_texture_lane_decline",
                format_args!(
                    "reason={reason} format={} aspect={aspect:?} family={}",
                    info.format.as_raw(),
                    self.0.seeds.family
                ),
            );
            return Ok(Err(reason));
        }
        Ok(Ok(geometry))
    }

    fn submit_tiled_seed(
        &self,
        geometry: &seed::Geometry,
        input: Input<'_>,
    ) -> Result<Option<Surface>, Error> {
        if matches!(input, Input::Cpu(_)) && input.bytes() as u64 > seed::NATIVE_LIMIT {
            // Do not create a second large packed allocation just to tile it.
            decline("large-seed-unmapped");
            return Ok(None);
        }
        let plan = match geometry.plan()? {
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
        seeds.graphics.track(lane.produce(
            geometry.info,
            &plan,
            input,
            &self.0.tiling,
            &seeds.timeline,
            seeds.family,
        ))
    }
}

fn decline(reason: &'static str) {
    platform::frame_trace::event("nvn_texture_lane_decline", format_args!("reason={reason}"));
}
