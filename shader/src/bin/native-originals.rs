//! Read-only validation of the actual native inventory through its runtime API.
use std::{collections::BTreeSet, path::Path, time::Instant};

fn main() {
    if let Err(error) = run() {
        eprintln!("native-originals: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut arguments = std::env::args().skip(1);
    let root = arguments
        .next()
        .ok_or("usage: native-originals NATIVE_SOURCE_ROOT")?;
    if arguments.next().is_some() {
        return Err("usage: native-originals NATIVE_SOURCE_ROOT".into());
    }
    let root = Path::new(&root);
    let inventory = shader::archive::SourceInventory::load_native(root)
        .map_err(|error| format!("{error:?}"))?;
    let sources: BTreeSet<_> = inventory
        .programs
        .iter()
        .flat_map(|program| program.stages.iter().map(|stage| stage.source))
        .collect();
    let started = Instant::now();
    for (index, digest) in sources.iter().enumerate() {
        let source = shader::native::Source::load_original(root, digest)?;
        // Identity must be computable from the immutable normalized source;
        // compilation and GPU preparation are deliberately separate checks.
        let _ = source.identity();
        if index % 4096 == 0 {
            eprintln!(
                "native-originals checked={} total={} elapsed_ms={}",
                index + 1,
                sources.len(),
                started.elapsed().as_millis()
            );
        }
    }
    println!(
        "native-originals validated={} programs={} elapsed_ms={} read_only=true compilation=NOT_CHECKED",
        sources.len(),
        inventory.programs.len(),
        started.elapsed().as_millis()
    );
    Ok(())
}
