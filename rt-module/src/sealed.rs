//! Image owned by the loader after relocation.
//!
//! Bytes below `data_off` are shared. The data segment, including the bss tail,
//! is the only part this type hands out as mutable.

use std::fmt;

use crate::ctor;
use crate::dynamic::Dynamic;
use crate::error::LoadError;
use crate::nso::NsoImage;
use crate::record::{GuestAddr, LayoutEntry, RtModule};

pub struct LoadedModule {
    pub module: RtModule,
    image: Vec<u8>,
}

impl LoadedModule {
    pub fn image(&self) -> &[u8] {
        &self.image
    }

    pub fn data(&self) -> &[u8] {
        &self.image[self.data_off()..]
    }

    pub fn data_mut(&mut self) -> &mut [u8] {
        let off = self.data_off();
        &mut self.image[off..]
    }

    pub fn into_image(self) -> (RtModule, Vec<u8>) {
        (self.module, self.image)
    }

    fn data_off(&self) -> usize {
        let off = self.module.data_off as usize;
        assert!(
            off <= self.image.len(),
            "data offset stays inside the image"
        );
        off
    }
}

impl fmt::Debug for LoadedModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedModule")
            .field("module", &self.module)
            .field("image_len", &self.image.len())
            .finish()
    }
}

pub(crate) fn seal(
    entry: LayoutEntry,
    image: NsoImage,
    dynamic: &Dynamic,
) -> Result<LoadedModule, LoadError> {
    let base = entry.base.get();
    let ctor_flag = ctor::flag(
        &image.bytes,
        base,
        dynamic.init,
        image.data_off,
        entry.size,
        entry.name,
    )?;
    let module = RtModule {
        name: entry.name,
        base: entry.base,
        size: entry.size,
        text_end: image.text_end,
        data_off: image.data_off,
        init: dynamic
            .init
            .map(|off| GuestAddr::new(base.wrapping_add(off))),
        init_array: dynamic
            .init_array
            .map(|off| GuestAddr::new(base.wrapping_add(off))),
        init_array_size: dynamic.init_array_size,
        ctor_flag: ctor_flag.map(GuestAddr::new),
    };
    Ok(LoadedModule {
        module,
        image: image.bytes,
    })
}
