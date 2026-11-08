mod bind;
mod hash;
mod linked;
mod linked_emit;
mod nso_file;
mod place;
mod place_edge;
mod reject_file;
mod reject_layout;
mod reject_reloc;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{GuestAddr, LayoutEntry, LoadError, LoadedModule, ModuleName, RelocationBindings};

static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(1);

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let n = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("rt-module-{label}-{n}-{}", std::process::id()));
        std::fs::create_dir_all(&path).expect("scratch directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        std::fs::write(self.0.join(name), bytes).expect("write fixture");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn entry(name: ModuleName, base: u64, size: u64) -> LayoutEntry {
    LayoutEntry {
        name,
        base: GuestAddr::new(base),
        size,
    }
}

fn load_one(dir: &Path, size: u64) -> Result<LoadedModule, LoadError> {
    load_one_at(dir, crate::FIRST_BASE.get(), size)
}

fn load_one_at(dir: &Path, base: u64, size: u64) -> Result<LoadedModule, LoadError> {
    let layout = [entry(ModuleName::Main, base, size)];
    let mut loaded = crate::load(dir, &layout, RelocationBindings::NONE)?;
    Ok(loaded.remove(0))
}

fn qword(bytes: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(bytes[off..off + 8].try_into().expect("qword"))
}
