//! Headless consumer of the normal CPU workers and immutable artifact store.
use super::*;
use std::{io::Write, time::Instant};
mod candidates;
mod claims;
mod coverage;
mod graphics;
mod input_inventory;
mod publication;
mod stream;
pub use stream::stream_native_cpu;

#[derive(Debug)]
pub struct CpuPreparationReport {
    pub sources: usize,
    pub typed_recipes: usize,
    pub compute_artifacts: usize,
    pub retained_graphics: usize,
    /// Retained requests whose exact and eligible generic artifact sets checked.
    /// Equivalent requests may share the same immutable store record.
    pub graphics_artifacts: usize,
    pub generic_graphics_artifacts: usize,
    pub graphics_unavailable: usize,
    pub asset_vertex_candidates: usize,
    pub asset_vertex_artifacts: usize,
    pub asset_vertex_unavailable: usize,
    pub asset_vertex_cache_hits: usize,
    pub declared_programs: usize,
    pub declared_stages: usize,
    pub unresolved_declarations: usize,
    pub coverage_manifest: String,
    pub whole_title_ready: bool,
    pub live_typed_specializations: usize,
    pub unavailable: usize,
    pub eligibility_hits: usize,
    pub analyzed: usize,
    pub elapsed_ms: u128,
}

/// Prepare for an explicitly supplied execution target without creating a GPU.
/// Receipts name real artifacts, never driver objects or restored guest roots.
pub fn prepare_native_cpu(
    root: &Path,
    target: CpuPreparationTarget,
    fault_source: Option<[u8; 32]>,
    graphics_device: Option<([u32; 8], u32)>,
    assets: Option<shader::archive::vertex_profiles::Inventory>,
    receipts: &mut dyn Write,
) -> Result<CpuPreparationReport, Error> {
    if !target.compute_subgroup_size.is_power_of_two() || target.compute_subgroup_size > 128 {
        return Err(Error::Argument.context("native CPU preparation target subgroup"));
    }
    stream::run(
        root,
        NativePreparationScope::Archive,
        target,
        fault_source,
        graphics_device,
        assets,
        None,
        receipts,
    )
}

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
