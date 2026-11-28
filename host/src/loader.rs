//! Prepared ExeFS, NPDM, RomFS, layout, mapping, constructors, and native library loading.

pub(crate) mod exefs {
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
}

pub(crate) mod npdm {
    //! `main.npdm` check from `rt_boot`.
    //!
    //! The main thread is priority 44, core 0, and a 1 MiB stack. A different
    //! META record is a different game build.

    use std::path::Path;

    use kernel::{CoreId, MAIN_STACK_BYTES, Priority};

    use crate::error::Error;

    /// Zelda application id (`RT_APPLICATION_ID`).
    const APPLICATION_ID: u64 = 0x0400_4860_24de_c000;

    /// Refuse a prepared ExeFS whose `main.npdm` is not this runtime's main thread.
    pub fn check(dir: &Path) -> Result<(), Error> {
        let path = dir.join("main.npdm");
        let bytes = std::fs::read(&path).map_err(|err| Error::Read {
            name: "main.npdm",
            path,
            detail: err.to_string(),
        })?;
        let header = parse(&bytes)?;
        if header.program_id != APPLICATION_ID {
            return Err(Error::Npdm(format!(
                "main.npdm program id {:#x} differs from {:#x}",
                header.program_id, APPLICATION_ID
            )));
        }
        if header.priority != Priority::MAIN.raw()
            || header.core != CoreId::MAIN.index()
            || u64::from(header.stack) != MAIN_STACK_BYTES
        {
            return Err(Error::Npdm(format!(
                "main.npdm asks for priority {}, core {}, stack {:#x}",
                header.priority, header.core, header.stack
            )));
        }
        Ok(())
    }

    struct Meta {
        program_id: u64,
        priority: u8,
        core: u8,
        stack: u32,
    }

    fn parse(bytes: &[u8]) -> Result<Meta, Error> {
        if bytes.len() < 0x80 || &bytes[..4] != b"META" {
            return Err(Error::Npdm("main.npdm has no META header".to_string()));
        }
        let aci_offset = u32_at(bytes, 0x70) as usize;
        let aci_size = u32_at(bytes, 0x74) as usize;
        let aci_fits = aci_offset
            .checked_add(aci_size)
            .is_some_and(|end| end <= bytes.len());
        if aci_size < 0x18 || !aci_fits || &bytes[aci_offset..aci_offset + 4] != b"ACI0" {
            return Err(Error::Npdm(
                "main.npdm has no valid ACI0 program identity".to_string(),
            ));
        }
        Ok(Meta {
            program_id: u64_at(bytes, aci_offset + 0x10),
            priority: bytes[0x0e],
            core: bytes[0x0f],
            stack: u32_at(bytes, 0x1c),
        })
    }

    fn u32_at(bytes: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
    }

    fn u64_at(bytes: &[u8], off: usize) -> u64 {
        let mut buf = [0u8; 8];
        buf.copy_from_slice(&bytes[off..off + 8]);
        u64::from_le_bytes(buf)
    }
}

pub(crate) mod content {
    //! Real content and a separate persistent profile for the Rust runtime.

    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, RwLock};

    use crate::error::Error;

    pub struct Ready {
        pub files: Arc<RwLock<fs::FileSystem>>,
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
                files: Arc::new(RwLock::new(fs::FileSystem::new(rom, host))),
                system: Arc::new(Mutex::new(system)),
                fsr_assets: assets.to_path_buf(),
                rom_files,
            })
        }

        pub fn rom_files(&self) -> u64 {
            self.rom_files
        }
    }
}

pub(crate) mod place {
    //! Bases from NSO image sizes, translated into the loader's layout rows.
    //!
    //! `lifter` and `rt-module` each own a `ModuleName` and a `GuestAddr`. The
    //! names match. This file is the bridge.

    use lifter::ModuleName as LiftedName;
    use rt_module::{GuestAddr, LayoutEntry, ModuleName as LoadedName};

    use crate::error::Error;
    use crate::exefs::ModuleFile;

    pub fn layout(modules: &[ModuleFile]) -> Result<Vec<LayoutEntry>, Error> {
        let mut bytes = Vec::with_capacity(modules.len());
        for module in modules {
            bytes.push(lifter::ModuleBytes {
                name: lifted_name(module.name)?,
                data_off: module.data_off,
                data_len: module.data_len,
                bss_size: module.bss_size,
            });
        }
        let placed = lifter::place_modules(&bytes)?;
        let mut layout = Vec::with_capacity(placed.modules.len());
        for entry in placed.modules {
            layout.push(LayoutEntry {
                name: loaded_name(entry.name),
                base: GuestAddr::new(entry.base.get()),
                size: entry.size,
            });
        }
        Ok(layout)
    }

    fn lifted_name(name: &str) -> Result<LiftedName, Error> {
        match name {
            "main" => Ok(LiftedName::Main),
            "subsdk0" => Ok(LiftedName::Subsdk0),
            "sdk" => Ok(LiftedName::Sdk),
            other => Err(Error::Unexpected {
                name: other.to_string(),
            }),
        }
    }

    fn loaded_name(name: LiftedName) -> LoadedName {
        match name {
            LiftedName::Main => LoadedName::Main,
            LiftedName::Subsdk0 => LoadedName::Subsdk0,
            LiftedName::Subsdk1 => LoadedName::Subsdk1,
            LiftedName::Subsdk2 => LoadedName::Subsdk2,
            LiftedName::Subsdk3 => LoadedName::Subsdk3,
            LiftedName::Subsdk4 => LoadedName::Subsdk4,
            LiftedName::Subsdk5 => LoadedName::Subsdk5,
            LiftedName::Subsdk6 => LoadedName::Subsdk6,
            LiftedName::Subsdk7 => LoadedName::Subsdk7,
            LiftedName::Subsdk8 => LoadedName::Subsdk8,
            LiftedName::Subsdk9 => LoadedName::Subsdk9,
            LiftedName::Sdk => LoadedName::Sdk,
        }
    }
}

pub(crate) mod plan {
    //! `nn::init::Start`, `nnMain`, and the per-module `DT_INIT` addresses.

    use rt_module::{LoadedModule, SymbolTable};

    use crate::fault::BootFault;

    /// Itanium name of `nn::init::Start(unsigned long, unsigned long, void (*)(), void (*)(), void (*)())`.
    pub const START_SYMBOL: &str = "_ZN2nn4init5StartEmmPFvvES2_S2_";

    /// One module whose `DT_INIT` the rtld callback runs.
    #[derive(Clone, Copy, Debug)]
    pub struct ModuleInit {
        pub name: &'static str,
        pub init: u64,
        pub ctor_flag: u64,
    }

    /// Addresses guest entry calls.
    pub struct Plan {
        pub start: u64,
        pub nnmain: u64,
        pub modules: Vec<ModuleInit>,
    }

    impl Plan {
        /// Resolve Start, `nnMain`, and each module constructor from the load.
        pub fn from_loaded(
            modules: &[LoadedModule],
            symbols: &SymbolTable,
        ) -> Result<Self, BootFault> {
            let start = symbols
                .get(START_SYMBOL)
                .ok_or(BootFault::NoSymbol { name: START_SYMBOL })?
                .get();
            let nnmain = symbols
                .get("nnMain")
                .ok_or(BootFault::NoSymbol { name: "nnMain" })?
                .get();
            let mut inits = Vec::with_capacity(modules.len());
            for module in modules {
                let name = module.module.name.as_str();
                let init = module
                    .module
                    .init
                    .ok_or(BootFault::MissingInit { module: name })?
                    .get();
                let ctor_flag = module
                    .module
                    .ctor_flag
                    .ok_or(BootFault::MissingFlag { module: name })?
                    .get();
                inits.push(ModuleInit {
                    name,
                    init,
                    ctor_flag,
                });
            }
            Ok(Self {
                start,
                nnmain,
                modules: inits,
            })
        }
    }
}

pub(crate) mod map {
    //! Reserve the guest map and copy each sealed image to its base.

    use memory::{AddressSpace, GuestAddr, ModuleImage, Range};
    use rt_module::{LayoutEntry, LoadedModule};
    use std::sync::{Arc, Mutex};

    use crate::error::Error;

    /// The host and kernel access the same identity-mapped guest address space.
    pub type SharedSpace = Arc<Mutex<AddressSpace>>;

    /// Reserve before binding host services; no module bytes are visible yet.
    pub fn reserve(layout: &[LayoutEntry]) -> Result<SharedSpace, Error> {
        let mut ranges = Vec::with_capacity(layout.len());
        for module in layout {
            ranges.push(Range {
                base: GuestAddr::new(module.base.get()),
                size: module.size,
            });
        }
        let mut space = AddressSpace::unreserved();
        space.reserve(&ranges, None, 0).map_err(Error::Memory)?;
        Ok(Arc::new(Mutex::new(space)))
    }

    /// Commit the relocated images and apply each module's read-only seal.
    pub fn install(shared: &SharedSpace, loaded: &[LoadedModule]) -> Result<(), Error> {
        let mut space = shared.lock().map_err(|_| {
            Error::Boot(crate::fault::BootFault::Poisoned {
                what: "guest memory",
            })
        })?;
        for module in loaded {
            let record = &module.module;
            let image = ModuleImage {
                name: record.name.as_str(),
                base: GuestAddr::new(record.base.get()),
                size: record.size,
                text_end: record.text_end,
                data_off: record.data_off,
            };
            space
                .install_image(image, module.image())
                .map_err(Error::Memory)?;
        }
        Ok(())
    }
}

#[allow(unsafe_code)]
pub(crate) mod ctors {
    //! The second rtld callback: call each module's `DT_INIT`.
    //!
    //! The constructor flag must read 2 afterwards. That is the value `DT_INIT`
    //! stores after it has walked the init array.

    use memory::GuestAddr;

    use crate::active;
    use crate::fault::BootFault;

    const CTOR_DONE: u32 = 2;

    pub(crate) fn run(cpu: *mut cpu::Cpu) {
        let stop = active::with_rest(|rest| {
            if rest.error.is_some() {
                return true;
            }
            if rest.inits_done {
                rest.error = Some(BootFault::InitsTwice);
                return true;
            }
            false
        });
        if stop {
            return;
        }
        let modules = active::with_rest(|rest| rest.modules.clone());
        for module in modules {
            // SAFETY: the callback owns this CPU. Nested native entry installs a
            // separate C jump root, so it cannot unwind this live Rust frame.
            if let Err(error) = crate::native::call(unsafe { &mut *cpu }, module.init, &[]) {
                active::with_rest(|rest| rest.error = Some(error));
                return;
            }
            if active::with_rest(|rest| rest.error.is_some()) {
                return;
            }
            let state = match read_flag(module.ctor_flag) {
                Ok(state) => state,
                Err(detail) => {
                    active::with_rest(|rest| {
                        rest.error = Some(BootFault::FlagRead {
                            module: module.name,
                            detail,
                        });
                    });
                    return;
                }
            };
            if state != CTOR_DONE {
                active::with_rest(|rest| {
                    rest.error = Some(BootFault::CtorState {
                        module: module.name,
                        state,
                    });
                });
                return;
            }
        }
        active::with_rest(|rest| rest.inits_done = true);
    }

    fn read_flag(addr: u64) -> Result<u32, memory::Error> {
        let mut buf = [0u8; 4];
        active::with_space(|space| space.read(GuestAddr::new(addr), &mut buf))?;
        Ok(u32::from_le_bytes(buf))
    }
}

#[allow(unsafe_code)]
pub(crate) mod native_load {
    //! Bind the trusted compiled guest to the prepared module layout.

    use std::path::Path;

    use compiled_guest::NativeGuest;
    use rt_module::LayoutEntry;

    use crate::{error::Error, fault::BootFault};

    pub(crate) fn open(
        path: &Path,
        layout: &[LayoutEntry],
        profile: &Path,
    ) -> Result<NativeGuest, Error> {
        // SAFETY: this CLI input is trusted native code built by the compiled-guest
        // builder, not a sandboxed plugin. ABI validation follows dlopen.
        let mut guest =
            unsafe { NativeGuest::load(path) }.map_err(|error| fault(error.to_string()))?;
        if guest.tick_hz() != crate::ticks::HZ {
            return Err(fault("compiled guest counter frequency mismatch"));
        }
        if guest.modules().len() != layout.len() {
            return Err(fault("module count mismatch"));
        }
        for (compiled, loaded) in guest.modules().iter().zip(layout) {
            if compiled.name != loaded.name.as_str()
                || compiled.base != loaded.base.get()
                || compiled.size != loaded.size
                || compiled.function_count == 0
            {
                return Err(fault(format!(
                    "compiled {} does not match the prepared layout",
                    compiled.name
                )));
            }
        }
        // SAFETY: the initial DSO owner has not been published to workers.
        let headroom = || platform::memory::memory_headroom().map(|p| p.available_bytes);
        unsafe { guest.prepare_hot_text(path, profile, fs::hash_file, headroom) }
            .map_err(|error| fault(error.to_string()))?;
        eprintln!(
            "host: compiled guest layout matched ({} functions)",
            guest
                .modules()
                .iter()
                .map(|module| module.function_count)
                .sum::<u64>()
        );
        Ok(guest)
    }

    fn fault(detail: impl Into<String>) -> Error {
        Error::Boot(BootFault::Native {
            detail: detail.into(),
        })
    }
}
