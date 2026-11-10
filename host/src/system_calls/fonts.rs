//! Real firmware fonts, copied once into persistent guest-visible allocations.

use std::path::PathBuf;

use super::{run, state};
use crate::{active, fault::BootFault};

pub(super) extern "C" fn load_state(cpu: *mut cpu::Cpu) {
    run(cpu, false, |a| state(|s| s.fonts.load_state(a[0] as i32)));
}

pub(super) extern "C" fn address(cpu: *mut cpu::Cpu) {
    run(cpu, false, |a| load(a[0] as i32).map(|font| font.0));
}

pub(super) extern "C" fn size(cpu: *mut cpu::Cpu) {
    run(cpu, false, |a| load(a[0] as i32).map(|font| font.1));
}

fn directory(default: Option<&PathBuf>) -> Result<PathBuf, ipc::Error> {
    if let Some(path) = std::env::var_os("TOTK_SHARED_FONTS").filter(|s| !s.is_empty()) {
        return Ok(path.into());
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let packaged = parent.join("shared-fonts");
            if packaged.join("0-standard.bfttf").is_file() {
                return Ok(packaged);
            }
        }
    }
    default.cloned().ok_or(ipc::Error::Fatal(
        "nn::pl: shared font directory unavailable; configure TOTK_SHARED_FONTS",
    ))
}

fn load(font_type: i32) -> Result<(u64, u64), BootFault> {
    let shared = active::with_rest(|rest| rest.system.clone());
    let mut system = shared.lock().map_err(|_| BootFault::Poisoned {
        what: "system fonts",
    })?;
    let fault = |detail| BootFault::Ipc { detail };
    system.fonts.load_state(font_type).map_err(fault)?;
    let index = font_type as usize;
    let dir = directory(system.font_dir.as_ref()).map_err(fault)?;
    let size = system.fonts.size(&dir, font_type).map_err(fault)?;
    if let Some(address) = system.font_addresses[index] {
        return Ok((address, size));
    }
    let bytes = system.fonts.file(&dir, font_type).map_err(fault)?;
    let address = active::with_space(|space| {
        let address = space.kernel_alloc(bytes.len() as u64, 16)?;
        space.write(address, bytes)?;
        Ok(address.get() + 8)
    })
    .map_err(|detail| BootFault::Memory { detail })?;
    system.font_addresses[index] = Some(address);
    eprintln!(
        "pl: shared font {font_type}: {size} bytes from {}",
        dir.display()
    );
    Ok((address, size))
}
