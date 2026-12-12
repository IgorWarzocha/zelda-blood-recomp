//! Physical query timestamps, converted into guest ticks before GPU/CPU use.

use crate::{Device, Error, allocation::Span, context::Context};
use ash::{ext, vk};
use std::sync::Arc;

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

impl Device {
    pub fn set_timestamp_clock(&mut self, now: fn() -> u64, hz: u64) -> Result<(), Error> {
        if self.has_timestamp_clock() || hz == 0 {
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
        self.install_timestamp_clock(clock);
        Ok(())
    }
}

pub(crate) struct Engine {
    ctx: Arc<Context>,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    reports: crate::upload_arena::Uploads,
}

impl Engine {
    pub(crate) fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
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
            pipeline: vk::Pipeline::null(),
            layout,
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
    pub(crate) fn reserve_epoch(&self) -> Result<Span, Error> {
        self.reports.reserve(&self.ctx, EPOCH_BYTES)
    }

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

// Report tables name a private coherent epoch in the same upload arena.
// Fill it at submission, not at recording, and retire it with its readers.
const EPOCH_BYTES: usize = 4 * size_of::<u64>();

pub(crate) struct Clock {
    pub engine: Arc<Engine>,
    now: fn() -> u64,
    hz: u64,
    scale: f64,
}

impl Clock {
    fn new(engine: Arc<Engine>, now: fn() -> u64, hz: u64) -> Self {
        let support = engine
            .ctx
            .timestamps
            .as_ref()
            .expect("qualified timestamp clock");
        let scale = support.period * hz as f64 / 1_000_000_000.0;
        Self {
            engine,
            now,
            hz,
            scale,
        }
    }

    pub fn install(&self, epoch: &Span) -> Result<(), Error> {
        let support = self
            .engine
            .ctx
            .timestamps
            .as_ref()
            .expect("qualified timestamp clock");
        let sample =
            unsafe { native_vk::timestamp_calibration::sample(&support.api, self.now, self.hz) }?;
        let words = [sample.gpu, sample.guest, support.mask, self.scale.to_bits()];
        let bytes: [u8; EPOCH_BYTES] = std::array::from_fn(|i| words[i / 8].to_ne_bytes()[i % 8]);
        crate::upload_arena::Mapped::initialize(epoch, &bytes)
    }
}
