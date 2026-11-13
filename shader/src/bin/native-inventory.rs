//! Bounded real-RomFS inventory comparison, with no compiler or GPU execution.
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::Path,
    time::Instant,
};

struct Input {
    name: String,
    offset: u64,
    size: u64,
}

fn take<'a>(input: &mut &'a [u8], length: usize) -> Result<&'a [u8], String> {
    let (part, rest) = input
        .split_at_checked(length)
        .ok_or("truncated archive capture index")?;
    *input = rest;
    Ok(part)
}

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 3 {
        return Err("usage: native-inventory ROMFS_IMAGE CAPTURE_INDEX NATIVE_SOURCE_ROOT".into());
    }
    let root = Path::new(&args[2]);
    let baseline = fs::read(root.join("native-programs.inventory")).map_err(|e| e.to_string())?;
    shader::archive::SourceInventory::load_native(root).map_err(|e| e.0)?;
    let mut image = File::open(&args[0]).map_err(|e| e.to_string())?;
    let image_size = image.metadata().map_err(|e| e.to_string())?.len();
    let bytes = fs::read(&args[1]).map_err(|e| e.to_string())?;
    let mut input = bytes.as_slice();
    if take(&mut input, 8)? != b"TKACAP01" {
        return Err("archive capture index magic".into());
    }
    let count = u32::from_le_bytes(take(&mut input, 4)?.try_into().unwrap());
    let mut inputs = Vec::new();
    for _ in 0..count {
        let length = u32::from_le_bytes(take(&mut input, 4)?.try_into().unwrap()) as usize;
        let name =
            String::from_utf8(take(&mut input, length)?.to_vec()).map_err(|e| e.to_string())?;
        let offset = u64::from_le_bytes(take(&mut input, 8)?.try_into().unwrap());
        let size = u64::from_le_bytes(take(&mut input, 8)?.try_into().unwrap());
        if size > 1024 * 1024 * 1024 || offset.checked_add(size).is_none_or(|end| end > image_size)
        {
            return Err(format!("actual archive image extent: {name}"));
        }
        inputs.push(Input { name, offset, size });
    }
    if !input.is_empty() {
        return Err("archive capture index trailing bytes".into());
    }
    for pass in ["seed", "warm"] {
        let start = Instant::now();
        let mut discovery = shader::archive::Discovery::new_native(root);
        for source in &inputs {
            image
                .seek(SeekFrom::Start(source.offset))
                .map_err(|e| e.to_string())?;
            let mut bytes = vec![0; usize::try_from(source.size).map_err(|e| e.to_string())?];
            image.read_exact(&mut bytes).map_err(|e| e.to_string())?;
            if source.name == "Pack/ZsDic.pack.zs" {
                discovery.dictionaries(&bytes).map_err(|e| e.0)?;
            } else {
                discovery.ingest(&source.name, &bytes).map_err(|e| e.0)?;
            }
        }
        let progress = discovery.finish().map_err(|e| e.0)?;
        let actual = fs::read(root.join("native-programs.inventory")).map_err(|e| e.to_string())?;
        if actual != baseline {
            return Err(format!(
                "{pass} inventory differs from actual game inventory"
            ));
        }
        println!(
            "native-inventory pass={pass} archives={} programs={} unique={} elapsed_ms={} actual_inventory_equal=true gpu=NOT_RUN",
            progress.archives,
            progress.programs,
            progress.unique_stages,
            start.elapsed().as_millis()
        );
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("native-inventory: {error}");
        std::process::exit(1);
    }
}
