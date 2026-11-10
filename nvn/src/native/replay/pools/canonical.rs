//! Default-off experiment: shaders and native guest code use the same pages.
use super::{Error, Runtime};
use crate::native::virtual_pool::Span;
use std::sync::{
    OnceLock,
    atomic::{AtomicU32, Ordering},
};

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let enabled = std::env::var("ZELDA_EXPERIMENT_CANONICAL_HOST_POOLS")
            .is_ok_and(|value| value == "1");
        if enabled {
            eprintln!("nvn: EXPERIMENT canonical imported host pools: GPU and native CPU share pinned guest pages; CPU/GPU exclusion relies on guest fences and existing writer admission, not CPU-write-watch proofs; watched-page driver import topology is experimental");
        }
        enabled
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
    if !enabled() {
        return Ok(false);
    }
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
            REPORT.call_once(|| eprintln!("nvn: canonical host pool imported: serial={} base={base:#x} size={:#x}; no shadow upload/readback", span.serial, span.size));
            Ok(true)
        }
        Err(vk::Error::Device) => Err(Error::Renderer(vk::Error::Device)),
        Err(error) => Ok(fallback(
            16,
            &format!("driver rejected host allocation: {error:?}"),
        )),
    }
}
