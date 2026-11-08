//! `main`, `subsdk0`, and `sdk` from a prepared ExeFS directory.
//!
//! `main.npdm` and `rtld` are not modules. Any other Horizon module file is
//! rejected so the layout cannot silently skip it. Only the NSO header is
//! read here. `rt-module` reads the file again when it seals the image.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::error::Error;

pub const REQUIRED: [&str; 3] = ["main", "subsdk0", "sdk"];

/// Bytes `rt-module` requires before it will parse an NSO header.
const NSO_MIN: u64 = 0x100;

/// Segment 2 memory offset. `rt-module` reads the same NSO field.
const DATA_MEM: usize = 0x34;
/// Decompressed data-segment length.
const DATA_SIZE: usize = 0x38;
/// BSS size. The lifter rounds `data_off + data_len + bss` up to 4 KiB.
const BSS: usize = 0x3c;

pub struct ModuleFile {
    pub name: &'static str,
    pub data_off: u64,
    pub data_len: u64,
    pub bss_size: u64,
}

pub fn prepared(dir: &Path) -> Result<Vec<ModuleFile>, Error> {
    let meta = std::fs::metadata(dir).map_err(|err| Error::Read {
        name: "exefs",
        path: dir.to_path_buf(),
        detail: err.to_string(),
    })?;
    if !meta.is_dir() {
        return Err(Error::NotDirectory(dir.to_path_buf()));
    }
    let present = module_names(dir)?;
    for name in REQUIRED {
        if !present.iter().any(|found| found == name) {
            return Err(Error::Missing {
                name,
                path: dir.join(name),
            });
        }
    }
    for name in &present {
        if !REQUIRED.contains(&name.as_str()) {
            return Err(Error::Unexpected { name: name.clone() });
        }
    }
    let mut modules = Vec::with_capacity(REQUIRED.len());
    for name in REQUIRED {
        modules.push(read_header(dir, name)?);
    }
    Ok(modules)
}

fn module_names(dir: &Path) -> Result<Vec<String>, Error> {
    let entries = std::fs::read_dir(dir).map_err(|err| Error::Read {
        name: "exefs",
        path: dir.to_path_buf(),
        detail: err.to_string(),
    })?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| Error::Read {
            name: "exefs",
            path: dir.to_path_buf(),
            detail: err.to_string(),
        })?;
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        if rt_module::ModuleName::from_exefs_name(&name).is_some() {
            names.push(name);
        }
    }
    Ok(names)
}

fn read_header(dir: &Path, name: &'static str) -> Result<ModuleFile, Error> {
    let path = dir.join(name);
    let mut file = File::open(&path).map_err(|err| read_err(name, &path, &err))?;
    let meta = file.metadata().map_err(|err| read_err(name, &path, &err))?;
    if !meta.is_file() {
        return Err(Error::Read {
            name,
            path,
            detail: "not a file".to_string(),
        });
    }
    if meta.len() < NSO_MIN {
        return Err(Error::Truncated { name, path });
    }
    let mut header = [0u8; 0x40];
    file.read_exact(&mut header)
        .map_err(|err| read_err(name, &path, &err))?;
    if &header[..4] != b"NSO0" {
        return Err(Error::NotNso { name, path });
    }
    Ok(ModuleFile {
        name,
        data_off: u64::from(read_u32(&header, DATA_MEM)),
        data_len: u64::from(read_u32(&header, DATA_SIZE)),
        bss_size: u64::from(read_u32(&header, BSS)),
    })
}

fn read_u32(header: &[u8; 0x40], off: usize) -> u32 {
    u32::from_le_bytes([
        header[off],
        header[off + 1],
        header[off + 2],
        header[off + 3],
    ])
}

fn read_err(name: &'static str, path: &Path, err: &std::io::Error) -> Error {
    Error::Read {
        name,
        path: path.to_path_buf(),
        detail: err.to_string(),
    }
}
