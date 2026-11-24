//! GPU-consumed raw pools prefer local bandwidth while preserving image headroom.
use super::{
    Memory, Request,
    memory::{allocate_type, memory_type, system_buffer_type},
};
use crate::{Error, context::Context};
use ash::vk;
use std::sync::Arc;

pub(super) fn raw_pool(
    ctx: &Arc<Context>,
    request: Request,
    cpu_visible: bool,
    site: &'static std::panic::Location<'static>,
) -> Result<(Memory, bool), Error> {
    use vk::MemoryPropertyFlags as M;
    let requirements = request.requirements;
    let coherent = M::HOST_VISIBLE | M::HOST_COHERENT;
    let local = cpu_visible
        .then(|| memory_type(ctx, requirements, M::DEVICE_LOCAL | coherent))
        .flatten()
        .or_else(|| memory_type(ctx, requirements, M::DEVICE_LOCAL));
    let system = system_buffer_type(ctx, requirements);
    let budget = ctx.renderer.device_memory_budget();
    // The driver budget includes current images, pools and driver storage.
    // A pool of 4 MiB or more keeps a fifth free, the same reserve as the
    // shared-desktop headroom guard. A smaller pool keeps a thirty-second.
    // Placement is permanent: a pool that misses device memory stays in
    // system memory, and the GPU reads every byte of it across the bus.
    // An unavailable budget retains the coherent system-memory fallback.
    let reserve = if requirements.size < 4 << 20 { 32 } else { 5 };
    let fits = budget.is_some_and(|[used, limit]| {
        used.saturating_add(requirements.size) < limit.saturating_sub(limit / reserve)
    });
    if let Some(index) = local
        && (fits || system.is_none())
    {
        match allocate_type(ctx, request, index, site) {
            Ok(memory) => {
                let flags = ctx.heaps.memory_types[index as usize].property_flags;
                let mapped = cpu_visible && flags.contains(coherent);
                eprintln!(
                    "nvn.raw_pool placement=device-local bytes={} memory_type={index} cpu_mapping={mapped} budget={budget:?}",
                    requirements.size,
                );
                return Ok((memory, mapped));
            }
            Err(Error::Vulkan(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)) if system.is_some() => {
                eprintln!(
                    "nvn.raw_pool local_allocation_failed bytes={} memory_type={index}; using coherent system memory",
                    requirements.size,
                );
            }
            Err(error) => return Err(error),
        }
    }
    let index = system.ok_or(Error::NoDevice("no compatible raw pool memory"))?;
    let memory = allocate_type(ctx, request, index, site)?;
    eprintln!(
        "nvn.raw_pool placement=system bytes={} memory_type={index} budget={budget:?}; device budget or capability fallback",
        requirements.size,
    );
    Ok((memory, true))
}
