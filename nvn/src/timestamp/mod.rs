//! Physical query timestamps, converted into guest ticks before GPU/CPU use.
mod epoch;
mod query;
mod storage;

use crate::{
    Device, Error, PhysicalSlice, Recorder,
    allocation::{Buffer, Span},
    commands::Op,
    context::Context,
};
use ash::{ext, vk};
use std::sync::{Arc, OnceLock};

pub(crate) use epoch::Clock;
pub(crate) use query::Batch;
pub(crate) use storage::POOLED_SLOTS;

/// Matches `vk/src/gpu/logical/policy.rs`: Vulkan 1.2 `hostQueryReset` is
/// enabled whenever the physical device supports it.
pub(crate) fn host_query_reset(ctx: &Context) -> bool {
    static CACHED: OnceLock<(vk::PhysicalDevice, bool)> = OnceLock::new();
    let query = || {
        let mut v12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut features2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut v12);
        unsafe {
            ctx.instance
                .get_physical_device_features2(ctx.physical, &mut features2);
        }
        v12.host_query_reset != 0
    };
    let &(physical, supported) = CACHED.get_or_init(|| (ctx.physical, query()));
    if physical == ctx.physical {
        supported
    } else {
        query()
    }
}

pub(crate) struct Support {
    pub api: ext::calibrated_timestamps::Device,
    pub mask: u64,
    pub period: f64,
}

impl Support {
    pub fn load(
        entry: &ash::Entry,
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        device: &ash::Device,
        caps: &crate::GpuCaps,
    ) -> Option<Self> {
        let bits = caps.timestamp_bits;
        let period = f64::from(caps.limits.timestamp_period);
        if !(1..=64).contains(&bits)
            || !period.is_finite()
            || period <= 0.0
            || caps.core.shader_float64 == 0
        {
            return None;
        }
        let instance_api = ext::calibrated_timestamps::Instance::new(entry, instance);
        let domains =
            unsafe { instance_api.get_physical_device_calibrateable_time_domains(physical) }
                .ok()?;
        if !domains.contains(&vk::TimeDomainEXT::DEVICE) {
            return None;
        }
        Some(Self {
            api: ext::calibrated_timestamps::Device::new(instance, device),
            mask: u64::MAX >> (64 - bits),
            period,
        })
    }
}

#[derive(Clone)]
pub(crate) struct Report {
    pub dst: Span,
    slot: u32,
    top: bool,
}

impl Report {
    pub(crate) fn position(&self) -> (u32, bool) {
        (self.slot, self.top)
    }
}

impl Device {
    pub(crate) fn report_engine(&mut self) -> Result<Arc<Engine>, Error> {
        if let Some(engine) = &self.report_executor {
            return Ok(engine.clone());
        }
        let engine = Arc::new(Engine::new(self.context())?);
        self.report_executor = Some(engine.clone());
        Ok(engine)
    }

    pub fn set_timestamp_clock(&mut self, now: fn() -> u64, hz: u64) -> Result<(), Error> {
        if self.timestamp_engine.is_some() || hz == 0 {
            return Err(Error::Invalid(
                "already installed or invalid NVN timestamp clock",
            ));
        }
        if self.context().timestamps.is_none() {
            return Err(Error::Invalid(
                "requires device-calibrated Vulkan timestamps and Float64",
            ));
        }
        let clock = Clock::new(self.report_engine()?, now, hz);
        self.preparation
            .0
            .clock
            .set(clock.engine.clone())
            .map_err(|_| Error::Invalid("NVN preparation clock already installed"))?;
        self.install_timestamp_clock(clock)?;
        Ok(())
    }
}

impl Recorder<'_> {
    pub fn report_timestamp(&mut self, dst: &PhysicalSlice, top: bool) -> Result<(), Error> {
        let report = self.timestamp_report(dst, top)?;
        self.ops.push(Op::Timestamp(report));
        Ok(())
    }

    pub(crate) fn timestamp_report(
        &mut self,
        dst: &PhysicalSlice,
        top: bool,
    ) -> Result<Report, Error> {
        if !self.timestamp_ready {
            return Err(Error::Invalid("NVN timestamp clock not installed"));
        }
        let dst = dst.slice(0, 16)?;
        if dst.address() % 16 != 0 {
            return Err(Error::Invalid("unaligned NVN timestamp record"));
        }
        self.attach(&dst, false, true, true)?;
        let slot = *self.timestamp_count;
        *self.timestamp_count = slot
            .checked_add(1)
            .ok_or(Error::Invalid("too many timestamps"))?;
        Ok(Report {
            dst: dst.span,
            slot,
            top,
        })
    }
}

pub(crate) struct Engine {
    ctx: Arc<Context>,
    queries: std::sync::Mutex<storage::Storage>,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    epoch: Arc<Buffer>,
    reports: crate::upload_arena::Uploads,
}

impl Engine {
    fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
        let epoch = Buffer::new(ctx, epoch::BYTES, false)?;
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(24)];
        let layout = unsafe {
            ctx.vk.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&push),
                None,
            )
        }?;
        let mut result = Self {
            ctx: ctx.clone(),
            queries: Default::default(),
            pipeline: vk::Pipeline::null(),
            layout,
            epoch,
            reports: crate::upload_arena::Uploads::shader_data(),
        };
        // Exact counters do not require a clock or Float64. Both capability
        // variants execute the same report table; only calibration is optional.
        let code: &[u8] = if ctx.timestamps.is_some() {
            include_bytes!(concat!(env!("OUT_DIR"), "/reports.comp.spv"))
        } else {
            include_bytes!(concat!(env!("OUT_DIR"), "/reports-counts.comp.spv"))
        };
        let words = code
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect::<Vec<_>>();
        let shader = native_vk::graphics::DeviceShaderStage {
            stage: vk::ShaderStageFlags::COMPUTE,
            spirv: &words,
            specialization: &[],
            subgroup32: false,
            full_subgroups: false,
        };
        result.pipeline = unsafe {
            ctx.renderer
                .create_cached_compute_utility(layout, &shader, "nvn.query_report")
        }?;
        Ok(result)
    }
}

impl Engine {
    pub(crate) fn report_data(&self, words: &[u64]) -> Result<Span, Error> {
        // Fully initialised u64 words have no padding. This borrows the same
        // native-endian representation previously copied with to_ne_bytes.
        let bytes = unsafe {
            std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), std::mem::size_of_val(words))
        };
        self.reports.capture(&self.ctx, bytes)
    }

    pub(crate) fn report_commands_address(&self, cmd: vk::CommandBuffer, address: u64, count: u32) {
        self.commands(cmd, &[address, u64::from(count), 0]);
    }

    pub(crate) fn sum_commands(
        &self,
        cmd: vk::CommandBuffer,
        counter: u64,
        source: u64,
        count: u32,
        reset: bool,
    ) {
        let mode = if reset { 2u64 } else { 1u64 };
        self.commands(cmd, &[counter, u64::from(count) | mode << 32, source]);
    }

    fn commands(&self, cmd: vk::CommandBuffer, words: &[u64]) {
        // The shared pipeline accepts the original fixed counter/result
        // addresses directly or the existing table and its dynamic patches.
        let push = unsafe {
            std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), std::mem::size_of_val(words))
        };
        unsafe {
            self.ctx
                .vk
                .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            self.ctx.vk.cmd_push_constants(
                cmd,
                self.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                push,
            );
            self.ctx.vk.cmd_dispatch(cmd, 1, 1, 1);
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe {
            self.ctx.vk.destroy_pipeline(self.pipeline, None);
            self.ctx.vk.destroy_pipeline_layout(self.layout, None);
        }
    }
}

fn buffer_barrier(buffer: vk::Buffer, offset: u64, size: u64) -> vk::BufferMemoryBarrier2<'static> {
    vk::BufferMemoryBarrier2::default()
        .buffer(buffer)
        .offset(offset)
        .size(size)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
}
