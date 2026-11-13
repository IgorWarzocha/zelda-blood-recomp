//! One bounded cold-analysis/warm-eligibility comparison on real originals.
use shader::native::{ArchiveEligibility, Compiler, Source, Stage};
use std::{
    collections::BTreeSet,
    path::Path,
    time::{Duration, Instant},
};

fn main() {
    if let Err(error) = run() {
        eprintln!("native-eligibility: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let started = Instant::now();
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 1 {
        return Err("usage: native-eligibility NATIVE_SOURCE_ROOT".into());
    }
    let root = Path::new(&args[0]);
    let inventory = shader::archive::SourceInventory::load_native(root)
        .map_err(|error| format!("{error:?}"))?;
    let digests: BTreeSet<_> = inventory
        .programs
        .iter()
        .flat_map(|program| program.stages.iter().map(|stage| stage.source))
        .collect();
    let mut compiler = Compiler::default();
    compiler.set_directory(root);
    let mut analyzed = Duration::ZERO;
    let mut cached = Duration::ZERO;
    let mut compared = 0;
    let mut unavailable = 0;
    for digest in &digests {
        if started.elapsed() >= Duration::from_secs(45) {
            break;
        }
        let begin = Instant::now();
        let source = Source::load_original(root, digest)?;
        let analysis = match source.analysis() {
            Ok(analysis) => analysis,
            Err(_) => {
                unavailable += 1;
                continue;
            }
        };
        let baseline = begin.elapsed();
        let expected = if analysis.program.stage == Stage::Compute && analysis.images.is_empty() {
            ArchiveEligibility::Compute
        } else {
            ArchiveEligibility::Typed
        };
        // Seed through the owning API, without deleting or replacing any cache.
        if compiler
            .archive_eligibility(&source)
            .map_err(|e| e.to_string())?
            != expected
        {
            return Err("seed eligibility differs from real source analysis".into());
        }
        let hits = compiler.archive_progress().cache_hits;
        let begin = Instant::now();
        let source = Source::load_original(root, digest)?;
        let actual = compiler
            .archive_eligibility(&source)
            .map_err(|e| e.to_string())?;
        let warm = begin.elapsed();
        if actual != expected || compiler.archive_progress().cache_hits != hits + 1 {
            return Err("warm receipt missing or differs from real source analysis".into());
        }
        analyzed += baseline;
        cached += warm;
        compared += 1;
    }
    println!(
        "native-eligibility compared={compared} unavailable={unavailable} inventory={} analysis_ms={:.3} warm_ms={:.3} elapsed_ms={} gpu=NOT_RUN gameplay=NOT_CHECKED",
        digests.len(),
        analyzed.as_secs_f64() * 1000.0,
        cached.as_secs_f64() * 1000.0,
        started.elapsed().as_millis()
    );
    if compared == 0 {
        return Err("no successful actual sources compared within budget".into());
    }
    Ok(())
}
