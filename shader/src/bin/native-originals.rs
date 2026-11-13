//! Read-only validation of the actual native inventory through its runtime API.
use std::{collections::BTreeSet, path::Path, time::Instant};

fn main() {
    if let Err(error) = run() {
        eprintln!("native-originals: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    const USAGE: &str = "usage: native-originals NATIVE_SOURCE_ROOT [--source SHA256]";
    let mut arguments = std::env::args().skip(1);
    let root = arguments.next().ok_or(USAGE)?;
    let selected = match arguments.next() {
        None => None,
        Some(flag) if flag == "--source" => {
            let value = arguments.next().ok_or(USAGE)?;
            if value.len() != 64
                || !value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return Err("source must be a lowercase SHA256 identity".into());
            }
            let mut identity = [0; 32];
            for (index, byte) in identity.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)
                    .map_err(|error| error.to_string())?;
            }
            Some((value, identity))
        }
        Some(_) => return Err(USAGE.into()),
    };
    if arguments.next().is_some() {
        return Err(USAGE.into());
    }
    let root = Path::new(&root);
    if let Some((selected, identity)) = selected {
        let source = shader::native::Source::load_native(root, &identity)?;
        if source.identity() != identity {
            return Err("selected native source identity mismatch".into());
        }
        println!(
            "native-originals validated_source={selected} control_bytes={} code_bytes={} read_only=true compilation=NOT_CHECKED execution=NOT_CHECKED",
            source.control().len(),
            source.code().len()
        );
        return Ok(());
    }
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
