//! Headless consumer of the normal CPU workers and immutable artifact store.
use super::*;
use std::{io::Write, time::Instant};
mod claims;
mod stream;
pub use stream::stream_native_cpu;

#[derive(Debug)]
pub struct CpuPreparationReport {
    pub sources: usize,
    pub typed_recipes: usize,
    pub compute_artifacts: usize,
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
    receipts: &mut dyn Write,
) -> Result<CpuPreparationReport, Error> {
    if !target.compute_subgroup_size.is_power_of_two() || target.compute_subgroup_size > 128 {
        return Err(Error::Argument.context("native CPU preparation target subgroup"));
    }
    let started = Instant::now();
    let digests = archive_digests(root)?;
    let recipes = native_shader::recipes::Recipes::open(root)?.take_pending();
    let mut compiler = n::Compiler::default();
    compiler.set_directory(root);
    let mut compute_artifacts = 0;
    let sources = sources::compile(
        root,
        &digests,
        &recipes,
        target,
        fault_source,
        compiler.fork_worker(),
        |event| {
            if let sources::Event::Variant { variant, .. } = event {
                writeln!(
                    receipts,
                    "artifact\t{}\t{}\t{}",
                    hex(&variant.source),
                    hex(&variant.artifact.fingerprint),
                    variant.artifact.spirv.len() * 4,
                )
                .map_err(|error| Error::Unsupported(format!("CPU artifact receipt: {error}")))?;
                compute_artifacts += 1;
            }
            Ok(())
        },
    )?;
    for worker in sources.compilers {
        compiler
            .merge_prepared(worker)
            .map_err(|error| Error::Unsupported(format!("native CPU compiler handoff: {error}")))?;
    }
    let eligibility = compiler.archive_progress();
    receipts
        .flush()
        .map_err(|error| Error::Unsupported(format!("CPU receipt flush: {error}")))?;
    Ok(CpuPreparationReport {
        sources: digests.len(),
        typed_recipes: recipes.len(),
        compute_artifacts,
        live_typed_specializations: sources.typed,
        unavailable: sources.unavailable,
        eligibility_hits: eligibility.cache_hits,
        analyzed: eligibility.analyzed,
        elapsed_ms: started.elapsed().as_millis(),
    })
}

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
