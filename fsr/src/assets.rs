//! Load one INT8 asset set: 29 SPIR-V passes and `initializer.bin`.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::Error;
use crate::passes::PASSES;
use crate::reflect::{self, Reflection};

pub struct PassFile {
    pub name: &'static str,
    pub words: Vec<u32>,
    pub reflection: Reflection,
}

pub struct Loaded {
    pub set: String,
    pub passes: Vec<PassFile>,
    pub initializer: Vec<u8>,
}

/// `t1080` or `t2160`, then `_m0` or `_m1`.
pub fn asset_set(output_width: u32, output_height: u32, ultra_performance: bool) -> String {
    let tier = if output_width > 1920 || output_height > 1080 {
        "t2160"
    } else {
        "t1080"
    };
    let mode = if ultra_performance { "_m1" } else { "_m0" };
    format!("{tier}{mode}")
}

pub fn load(dir: &Path, set: &str) -> Result<Loaded, Error> {
    let mut passes = Vec::with_capacity(PASSES.len());
    for name in PASSES {
        let path = dir.join(set).join(format!("{name}.spv"));
        let bytes = read_limited(&path)?;
        if bytes.len() % 4 != 0 {
            return Err(Error::Assets(format!(
                "{} is not SPIR-V words",
                path.display()
            )));
        }
        let mut words = Vec::with_capacity(bytes.len() / 4);
        for chunk in bytes.chunks_exact(4) {
            words.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
        let reflection = reflect::reflect(&words)
            .map_err(|detail| Error::Assets(format!("{}: {detail}", path.display())))?;
        if reflection.matrices || reflection.local_size.iter().any(|axis| *axis == 0) {
            return Err(Error::Assets(format!(
                "{}: expected the 4.1.1 INT8 asset variant",
                path.display()
            )));
        }
        passes.push(PassFile {
            name,
            words,
            reflection,
        });
    }
    let weights = dir.join(set).join("initializer.bin");
    let initializer = read_limited(&weights)?;
    if initializer.len() != 131_072 {
        return Err(Error::Assets(format!(
            "{} must be 131072 bytes",
            weights.display()
        )));
    }
    Ok(Loaded {
        set: set.to_string(),
        passes,
        initializer,
    })
}

fn read_limited(path: &PathBuf) -> Result<Vec<u8>, Error> {
    let meta =
        fs::metadata(path).map_err(|_| Error::Assets(format!("missing {}", path.display())))?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > 16 * 1024 * 1024 {
        return Err(Error::Assets(format!("missing {}", path.display())));
    }
    fs::read(path).map_err(|_| Error::Assets(format!("unreadable {}", path.display())))
}
