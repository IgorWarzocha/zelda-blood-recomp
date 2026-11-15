//! Bounded source-only eligibility receipts over the real archive inventory.
use shader::native::{SingleSampledImage, Source, Stage};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::{Duration, Instant},
};

fn main() {
    if let Err(error) = run() {
        eprintln!("native-image-coverage: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 1 {
        return Err("usage: native-image-coverage NATIVE_SOURCE_ROOT".into());
    }
    let root = Path::new(&args[0]);
    let inventory_bytes =
        std::fs::read(root.join("native-programs.inventory")).map_err(|e| e.to_string())?;
    let inventory_hash: String = ampere_spirv::sha256(&inventory_bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let inventory =
        shader::archive::SourceInventory::load_native(root).map_err(|e| format!("{e:?}"))?;
    let digests: BTreeSet<_> = inventory
        .programs
        .iter()
        .flat_map(|program| program.stages.iter().map(|stage| stage.source))
        .collect();
    let started = Instant::now();
    let mut counts = BTreeMap::<String, usize>::new();
    let mut processed = 0;
    eprintln!(
        "native-image-coverage compiler_id={} inventory_sha256={inventory_hash} programs={} unique_sources={} budget_seconds=45",
        shader::native::compiler_identity(),
        inventory.programs.len(),
        digests.len()
    );
    println!("source\tstage\tsource_eligibility\tbank\tbyte\timage_uses");
    for digest in &digests {
        if started.elapsed() >= Duration::from_secs(45) {
            break;
        }
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        let source = match Source::load_original(root, digest) {
            Ok(source) => source,
            Err(error) => {
                *counts.entry("SourceFailure".into()).or_default() += 1;
                println!("{hex}\tUnknown\tSourceFailure:{error}\t-\t-\t-");
                processed += 1;
                continue;
            }
        };
        let stage = match source.info() {
            Ok(info) => info.stage,
            Err(error) => {
                *counts.entry("InspectionFailure".into()).or_default() += 1;
                println!("{hex}\tUnknown\tInspectionFailure:{error}\t-\t-\t-");
                processed += 1;
                continue;
            }
        };
        if !matches!(stage, Stage::Vertex | Stage::Fragment) {
            *counts.entry(format!("{stage:?}:OtherStage")).or_default() += 1;
            processed += 1;
            continue;
        }
        let analysis = match source.analysis() {
            Ok(analysis) => analysis,
            Err(error) => {
                *counts
                    .entry(format!("{stage:?}:AnalysisFailure"))
                    .or_default() += 1;
                println!("{hex}\t{stage:?}\tAnalysisFailure:{error}\t-\t-\t-");
                processed += 1;
                continue;
            }
        };
        let (verdict, bank, byte) = match SingleSampledImage::from_uses(&analysis.images) {
            Ok(recipe) => (
                "Candidate".to_owned(),
                recipe.bank.to_string(),
                recipe.byte.to_string(),
            ),
            Err(reason) => (format!("{reason:?}"), "-".into(), "-".into()),
        };
        *counts.entry(format!("{stage:?}:{verdict}")).or_default() += 1;
        println!(
            "{hex}\t{stage:?}\t{verdict}\t{bank}\t{byte}\t{}",
            analysis.images.len()
        );
        processed += 1;
    }
    eprintln!(
        "native-image-coverage processed={processed} inventory={} remaining={} elapsed_ms={} counts={counts:?} source_only=true runtime_admission=NOT_PROVEN compilation=NOT_RUN gpu=NOT_RUN",
        digests.len(),
        digests.len() - processed,
        started.elapsed().as_millis()
    );
    Ok(())
}
