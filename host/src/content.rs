//! Real content and a separate persistent profile for the Rust runtime.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::error::Error;

pub struct Ready {
    pub files: Arc<Mutex<fs::FileSystem>>,
    pub system: Arc<Mutex<crate::system_calls::State>>,
    pub fsr_assets: PathBuf,
    rom_files: u64,
}

impl Ready {
    pub fn open(romfs: &Path, assets: &Path, profile: &Path) -> Result<Self, Error> {
        let rom = fs::romfs::RomFs::open_prepared(romfs).map_err(Error::RomFs)?;
        let rom_files = rom.file_count();
        let account = ipc::system::Account::load(profile)
            .map_err(|detail| Error::Boot(crate::fault::BootFault::Ipc { detail }))?;
        let uid = account.uid();
        let mut host = fs::host::HostFs::default();
        host.set_profile(profile)
            .map_err(|err| Error::Report(format!("profile: {err:?}")))?;
        host.set_account(fs::AccountUid {
            low: uid.lo,
            high: uid.hi,
        })
        .map_err(|err| Error::Report(format!("profile account: {err:?}")))?;
        let mut system = crate::system_calls::State::new(account);
        system.set_font_dir(romfs);
        Ok(Self {
            files: Arc::new(Mutex::new(fs::FileSystem::new(rom, host))),
            system: Arc::new(Mutex::new(system)),
            fsr_assets: assets.to_path_buf(),
            rom_files,
        })
    }

    pub fn rom_files(&self) -> u64 {
        self.rom_files
    }
}

pub use crate::shader_preparation::prepare_shader_sources;
