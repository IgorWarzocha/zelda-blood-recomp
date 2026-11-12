//! Offline transformation of a captured glyph VS with the runtime instrumenter.
use nvn::native::Error;
use std::{io::Write, path::Path};

#[path = "../native/replay/graphics/native/output_capture.rs"]
mod output_capture;

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 3 {
        return Err("usage: capture-vertex-output INPUT.spv OUTPUT.spv BDA_HEX\nOffline only: BDA is embedded, never dereferenced; no invocation data is generated.".into());
    }
    let address = args[2].to_str().ok_or("BDA must be UTF-8 hexadecimal")?;
    let address = u64::from_str_radix(address.trim_start_matches("0x"), 16)
        .map_err(|error| format!("BDA: {error}"))?;
    let bytes = std::fs::read(Path::new(&args[0])).map_err(|error| error.to_string())?;
    if bytes.len() % 4 != 0 {
        return Err("input SPIR-V is not whole words".into());
    }
    let words: Vec<_> = bytes
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect();
    let patched = output_capture::instrument(&words, address)
        .map_err(|error| format!("instrumentation: {error:?}"))?;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(Path::new(&args[1]))
        .map_err(|error| error.to_string())?;
    for word in &patched {
        output
            .write_all(&word.to_le_bytes())
            .map_err(|error| error.to_string())?;
    }
    output.sync_all().map_err(|error| error.to_string())?;
    println!(
        "captured VS transformed: original_words={} patched_words={} embedded_bda={address:#x} capacity_vertices={} capacity_instances={} capture_bytes={}; offline artifact only, no GPU execution or invocation evidence",
        words.len(),
        patched.len(),
        output_capture::VERTICES,
        output_capture::INSTANCE_CAPACITY,
        output_capture::BUFFER_BYTES
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
