//! Read display devices from a drm class directory.
//!
//! [`probe_target`] is the desktop entry. It is not called from registration,
//! and nothing in this crate opens the device.

use std::fs;
use std::path::Path;

use super::error::Error;
use super::gpu::{accept, Gpu, KernelDriver, PciSlot};

/// Device from `/sys/class/drm` that [`super::gpu::accept`] would allow.
///
/// An integrated function with no discrete target is [`Error::IntegratedGpu`].
pub fn probe_target() -> Result<Gpu, Error> {
    read_target(Path::new("/sys/class/drm"))
}

/// Same selection as [`probe_target`] for a caller-supplied drm directory.
pub fn read_target(drm: &Path) -> Result<Gpu, Error> {
    let mut cards = Vec::new();
    let entries = match fs::read_dir(drm) {
        Ok(entries) => entries,
        Err(_) => return Err(Error::NotTargetGpu),
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !is_card(&name) {
            continue;
        }
        if let Some(gpu) = read_card(&entry.path()) {
            cards.push(gpu);
        }
    }
    if let Some(gpu) = cards.iter().copied().find(|gpu| accept(gpu).is_ok()) {
        return Ok(gpu);
    }
    if !cards.is_empty() && cards.iter().all(|gpu| gpu.slot.integrated()) {
        return Err(Error::IntegratedGpu);
    }
    Err(Error::NotTargetGpu)
}

fn is_card(name: &str) -> bool {
    name.strip_prefix("card")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn read_card(card: &Path) -> Option<Gpu> {
    let device = card.join("device");
    let vendor = hex(&fs::read_to_string(device.join("vendor")).ok()?)?;
    let id = hex(&fs::read_to_string(device.join("device")).ok()?)?;
    let uevent = fs::read_to_string(device.join("uevent")).unwrap_or_default();
    let slot = slot_from_uevent(&uevent)?;
    Some(Gpu {
        vendor,
        device: id,
        slot,
        driver: driver(&device),
    })
}

fn driver(device: &Path) -> KernelDriver {
    let name = fs::read_link(device.join("driver")).ok().and_then(|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string)
    });
    match name.as_deref() {
        Some("amdgpu") => KernelDriver::Amdgpu,
        _ => KernelDriver::Other,
    }
}

fn slot_from_uevent(text: &str) -> Option<PciSlot> {
    for line in text.lines() {
        let Some(value) = line.strip_prefix("PCI_SLOT_NAME=") else {
            continue;
        };
        return parse_slot(value.trim());
    }
    None
}

fn parse_slot(text: &str) -> Option<PciSlot> {
    let mut parts = text.rsplit(':');
    let dev_fn = parts.next()?;
    let bus = parts.next()?;
    let (device, function) = dev_fn.split_once('.')?;
    Some(PciSlot {
        bus: u8::from_str_radix(bus, 16).ok()?,
        device: u8::from_str_radix(device, 16).ok()?,
        function: u8::from_str_radix(function, 16).ok()?,
    })
}

fn hex(text: &str) -> Option<u32> {
    let text = text.trim().trim_start_matches("0x");
    u32::from_str_radix(text, 16).ok()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::process;

    use super::*;
    use crate::entry::gpu::{AMD, NAVI48};

    struct Tmp(PathBuf);

    impl Tmp {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!("nvn-drm-{}-{label}", process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn card(root: &PathBuf, name: &str, vendor: u32, device: u32, slot: &str, driver_name: &str) {
        let device_dir = root.join(name).join("device");
        fs::create_dir_all(&device_dir).unwrap();
        fs::write(device_dir.join("vendor"), format!("0x{vendor:04x}\n")).unwrap();
        fs::write(device_dir.join("device"), format!("0x{device:04x}\n")).unwrap();
        fs::write(device_dir.join("uevent"), format!("PCI_SLOT_NAME={slot}\n")).unwrap();
        symlink(driver_name, device_dir.join("driver")).unwrap();
    }

    #[test]
    fn an_integrated_function_alone_is_not_a_target_and_navi48_is() {
        let only = Tmp::new("integrated");
        card(&only.0, "card0", AMD, NAVI48, "0000:00:02.0", "amdgpu");
        card(&only.0, "card0-DP-1", AMD, NAVI48, "0000:00:02.0", "amdgpu");
        assert_eq!(read_target(&only.0), Err(Error::IntegratedGpu));

        let both = Tmp::new("discrete");
        card(&both.0, "card1", 0x1234, 0x10, "0000:00:02.0", "other");
        card(&both.0, "card2", AMD, NAVI48, "0000:01:00.0", "amdgpu");
        let gpu = read_target(&both.0).unwrap();
        assert_eq!(gpu.device, NAVI48);
        assert_eq!(gpu.slot.bus, 1);
        assert_eq!(gpu.driver, KernelDriver::Amdgpu);
    }
}
