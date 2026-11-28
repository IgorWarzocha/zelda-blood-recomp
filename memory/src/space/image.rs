//! Place one sealed module image in the reserved window.
//!
//! Commit, copy, then protect `[base, base + data_off)` read-only. The data
//! segment, including bss, stays read-write. Guest instructions are not
//! executed from these pages.

use super::{Module, place::align_up};
use crate::host::Protect;
use crate::{Error, ModuleImage, PAGE_SIZE};

impl super::AddressSpace {
    /// Copy `bytes` to `image.base` and seal the prefix.
    ///
    /// `bytes.len()` must equal `image.size`. A second image at the same base
    /// is refused.
    pub fn install_image(&mut self, image: ModuleImage, bytes: &[u8]) -> Result<(), Error> {
        self.ready()?;
        self.check_image(&image, bytes.len())?;
        let base = image.base.get();
        self.commit(base, image.size, "module image")?;
        self.write(image.base, bytes)?;
        if image.data_off > 0 {
            self.protect(base, image.data_off, Protect::Read, "sealed module")?;
        }
        self.modules.push(Module { image, perm: None });
        Ok(())
    }

    pub(super) fn image_bytes(&self) -> u64 {
        let mut total = 0u64;
        for module in &self.modules {
            total = total.saturating_add(module.image.size);
        }
        align_up(total, PAGE_SIZE).unwrap_or(u64::MAX)
    }

    fn check_image(&self, image: &ModuleImage, len: usize) -> Result<(), Error> {
        if image.size == 0
            || image.size % PAGE_SIZE != 0
            || image.size != len as u64
            || image.data_off > image.size
            || image.data_off % PAGE_SIZE != 0
            || image.text_end > image.size
        {
            return Err(Error::Window);
        }
        let base = image.base.get();
        let end = base.checked_add(image.size).ok_or(Error::Window)?;
        if base < self.mods_lo || end > self.mods_hi {
            return Err(Error::Window);
        }
        if self
            .modules
            .iter()
            .any(|module| module.image.base == image.base)
        {
            return Err(Error::Window);
        }
        Ok(())
    }
}
