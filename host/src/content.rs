//! RomFS and the FSR 4.1.1 device opened before guest entry.
//!
//! The asset directory is the upscaler. A settings flag does not choose it.

use std::path::Path;

use crate::error::Error;

/// Display size the launch builds. This selects the `t1080_m0` asset set.
const OUTPUT_WIDTH: u32 = 1920;
const OUTPUT_HEIGHT: u32 = 1080;

pub struct Ready {
    rom: fs::romfs::RomFs,
    fsr: fsr::Upscaler,
}

impl Ready {
    pub fn open(romfs: &Path, assets: &Path) -> Result<Self, Error> {
        let rom = fs::romfs::RomFs::open_prepared(romfs).map_err(Error::RomFs)?;
        let mut fsr = fsr::Upscaler::open().map_err(Error::Fsr)?;
        fsr.build(&fsr::Request {
            assets: assets.to_path_buf(),
            ultra_performance: false,
            output_width: OUTPUT_WIDTH,
            output_height: OUTPUT_HEIGHT,
        })
        .map_err(Error::Fsr)?;
        Ok(Self { rom, fsr })
    }

    pub fn rom_files(&self) -> u64 {
        self.rom.file_count()
    }

    pub fn device(&self) -> &str {
        self.fsr.device_name()
    }

    pub fn asset_set(&self) -> String {
        fsr::asset_set(OUTPUT_WIDTH, OUTPUT_HEIGHT, false)
    }
}
