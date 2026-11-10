//! Eligible GPU buffers share pinned canonical pages with native guest code.
use super::{Error, Runtime};
use crate::native::virtual_pool::Span;
use std::sync::atomic::{AtomicU32, Ordering};

pub(super) fn vram_experiment() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("ZELDA_EXPERIMENT_VRAM_CANONICAL_POOLS").as_deref() == Ok("1")
    })
}

fn fallback(reason: u32, message: &str) -> bool {
    static REPORTED: AtomicU32 = AtomicU32::new(0);
    if REPORTED.fetch_or(reason, Ordering::Relaxed) & reason == 0 {
        eprintln!("nvn: canonical host pool shadow fallback: {message}");
    }
    false
}

pub(super) fn import(
    runtime: &Runtime,
    gpu: &mut vk::GameRenderer,
    id: u64,
    span: Span,
) -> Result<bool, Error> {
    // Guest fences and writer admission provide CPU/GPU exclusion. The pin
    // protects mapping lifetime; it is not a CPU-write-watch ownership proof.
    let span = runtime
        .pool_catalog()?
        .storage_span(span.serial, 0, span.storage_size)?;
    let Some(base) = span.cpu_address else {
        return Ok(fallback(1, "device-only backing"));
    };
    let Some(alignment) = gpu.host_import_alignment() else {
        return Ok(fallback(2, "Vulkan host import unavailable"));
    };
    // Import exactly this allocation: never pin neighbouring guest allocations
    // to satisfy driver alignment, and keep all existing buffer offsets intact.
    if alignment == 0 || base % alignment != 0 || span.size % alignment != 0 {
        return Ok(fallback(
            4,
            "whole backing does not meet host import alignment",
        ));
    }
    let pin = match ::memory::PinnedHostRange::new(
        runtime.memory.clone(),
        ::memory::GuestAddr::new(base),
        span.size,
    ) {
        Ok(pin) => pin,
        Err(error) => {
            return Ok(fallback(
                8,
                &format!("canonical pages cannot be pinned: {error}"),
            ));
        }
    };
    match gpu.import_host_buffer(id, pin) {
        Ok(()) => {
            static REPORT: std::sync::Once = std::sync::Once::new();
            REPORT.call_once(|| {
                let path = if vram_experiment() {
                    "EXPERIMENT VRAM working buffer; canonical GPU DMA, no CPU upload/readback/merge"
                } else {
                    "no shadow upload/readback"
                };
                eprintln!("nvn: canonical host pool imported: serial={} base={base:#x} size={:#x}; {path}", span.serial, span.size);
            });
            Ok(true)
        }
        Err(vk::Error::Device) => Err(Error::Renderer(vk::Error::Device)),
        Err(error) => Ok(fallback(
            16,
            &format!("driver rejected host allocation: {error:?}"),
        )),
    }
}
