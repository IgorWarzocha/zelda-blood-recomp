//! The inspected RADV host-event protocol. This is not a portable Vulkan
//! inference that a HOST barrier must finish before a later device stage.
//! See docs/host-producer-points.md for the source and cache-order proof.
use crate::{Error, PhysicalSlice, context::Context};
use ash::vk;
use std::{ffi::CStr, sync::Arc};

pub(super) fn supported(ctx: &Context) -> bool {
    let mut driver = vk::PhysicalDeviceDriverProperties::default();
    let properties = {
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut driver);
        unsafe {
            ctx.instance
                .get_physical_device_properties2(ctx.physical, &mut properties);
        }
        properties.properties
    };
    let info = unsafe { CStr::from_ptr(driver.driver_info.as_ptr()) }.to_string_lossy();
    let name = unsafe { CStr::from_ptr(properties.device_name.as_ptr()) }.to_string_lossy();
    let families = unsafe {
        ctx.instance
            .get_physical_device_queue_family_properties(ctx.physical)
    };
    let source = mesa_at_least(&info, (26, 2, 5));
    let supported = cfg!(all(
        target_os = "linux",
        target_arch = "x86_64",
        target_endian = "little"
    )) && driver.driver_id == vk::DriverId::MESA_RADV
        && properties.driver_version >= vk::make_api_version(0, 26, 2, 5)
        && properties.device_type == vk::PhysicalDeviceType::DISCRETE_GPU
        && name.ends_with("(RADV GFX1201)")
        && source
        && families.get(ctx.family as usize).is_some_and(|family| {
            family
                .queue_flags
                .contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
        });
    eprintln!(
        "nvn: host producer points qualified={supported} driver={:?} version={:#x} info={info:?} device={name:?} family={} fallback=timeline-point",
        driver.driver_id, properties.driver_version, ctx.family
    );
    supported
}

fn mesa_at_least(info: &str, min: (u32, u32, u32)) -> bool {
    let Some(rest) = info.strip_prefix("Mesa ") else {
        return false;
    };
    let ver = rest.split([' ', '-']).next().unwrap_or("");
    let mut parts = ver.split('.');
    let (Some(major), Some(minor), Some(patch)) = (
        parts.next().and_then(|s| s.parse::<u32>().ok()),
        parts.next().and_then(|s| s.parse::<u32>().ok()),
        parts.next().and_then(|s| s.parse::<u32>().ok()),
    ) else {
        return false;
    };
    parts.next().is_none() && (major, minor, patch) >= min
}

/// The event/observed-ready load may be WB while mapped payload loads are WC.
/// Keep both Rust/compiler acquire ordering and the native load-to-load fence.
#[inline]
pub(super) fn acquire_host_reads() {
    std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
    #[cfg(target_arch = "x86_64")]
    // SAFETY: x86_64 guarantees SSE2. The event path is additionally
    // restricted to the qualified Linux/x86_64 route.
    unsafe {
        std::arch::x86_64::_mm_lfence();
    }
}

/// Reset before admission, signalled once by this point, and never reused or
/// host-signalled. Physical retirement excludes destruction while pending.
pub(super) struct Marker {
    ctx: Arc<Context>,
    event: vk::Event,
}

impl Marker {
    pub fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
        let event = unsafe { ctx.vk.create_event(&vk::EventCreateInfo::default(), None) }?;
        if let Err(error) = unsafe { ctx.vk.reset_event(event) } {
            unsafe { ctx.vk.destroy_event(event, None) };
            return Err(error.into());
        }
        Ok(Self {
            ctx: ctx.clone(),
            event,
        })
    }

    pub fn record(&self, ctx: &Context, command: vk::CommandBuffer) {
        let event_scope = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)];
        unsafe {
            // The preceding fault copy and exact HOST releases are in this
            // same command buffer; the qualified RADV EOP orders the event.
            ctx.vk.cmd_set_event2(
                command,
                self.event,
                &vk::DependencyInfo::default().memory_barriers(&event_scope),
            );
        }
    }

    pub fn completed(&self) -> Result<bool, Error> {
        unsafe { self.ctx.vk.get_event_status(self.event) }.map_err(Into::into)
    }
}

impl Drop for Marker {
    fn drop(&mut self) {
        unsafe { self.ctx.vk.destroy_event(self.event, None) };
    }
}

/// An explicit availability/visibility release before either the qualified
/// event or an ALL_COMMANDS timeline signal observed by the host.
pub(super) fn release(ctx: &Context, command: vk::CommandBuffer, spans: &[PhysicalSlice]) {
    let barriers = spans
        .iter()
        .map(|slice| {
            vk::BufferMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::HOST)
                .dst_access_mask(vk::AccessFlags2::HOST_READ)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .buffer(slice.span.buffer.handle)
                .offset(slice.span.offset)
                .size(slice.span.len)
        })
        .collect::<Vec<_>>();
    unsafe {
        ctx.vk.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().buffer_memory_barriers(&barriers),
        );
    }
}
