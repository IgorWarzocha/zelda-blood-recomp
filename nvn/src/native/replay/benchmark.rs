//! Replay the real retained preparation boundary without a guest loop/window.
//! This measures native compilation, not gameplay performance or rendered output.
use std::path::Path;

use super::{Error, Executor};

pub struct CapturedPreparation {
    pub compute: usize,
    pub graphics: usize,
    pub identities: u64,
    pub elapsed_ms: u128,
}

/// `cache` is an isolated snapshot of actual captured shader/graphics recipes;
/// `driver_cache` is an independent owned Vulkan cache directory for this case.
/// Native phase timings are emitted by the same normal preparation path.
pub fn prepare_captured_pipelines(
    translator: &Path,
    cache: &Path,
    driver_cache: &Path,
    workers: usize,
) -> Result<CapturedPreparation, Error> {
    if std::env::var("ZELDA_SHADER_CAPTURE_MIGRATION").as_deref() == Ok("1") {
        return Err(Error::Unsupported("captured pipeline measurement requires strict current source provenance, not capture-only migration".into()));
    }
    if !translator.is_file() || !cache.join("graphics-recipes").is_dir() {
        return Err(Error::Unsupported(
            "provide a real translator and captured graphics recipe directory".into(),
        ));
    }
    let started = std::time::Instant::now();
    let mut gpu = vk::GameRenderer::open_with_surface_cache(&[], |_| 0, Some(driver_cache))
        .map_err(Error::Renderer)?;
    gpu.set_preparation_workers(workers)
        .map_err(Error::Renderer)?;
    let executor = Executor::open(
        gpu,
        translator,
        cache,
        crate::texture_lifetime::Owners::default(),
        Box::new(|| Ok(None)),
        |_| Ok(()),
        false,
    )?;
    let mut entries: Vec<_> = executor
        .installed
        .iter()
        .map(|(key, &id)| (0u8, id, key.as_bytes().to_vec()))
        .chain(
            executor
                .graphics_pipelines
                .iter()
                .map(|(key, &id)| (1u8, id, key.clone())),
        )
        .collect();
    entries.sort_unstable();
    let mut identities = 0xcbf29ce484222325u64;
    for (kind, id, key) in entries {
        for byte in [kind].into_iter().chain(id.to_le_bytes()).chain(key) {
            identities = (identities ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        }
    }
    Ok(CapturedPreparation {
        compute: executor.installed.len(),
        graphics: executor.graphics_pipelines.len(),
        identities,
        elapsed_ms: started.elapsed().as_millis(),
    })
}
