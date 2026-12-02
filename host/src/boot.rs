//! Map, schedule, then enter `nn::init::Start`.

use rt_module::{LoadedModule, SymbolTable};

use crate::enter;
use crate::error::Error;
use crate::map;
use crate::plan::Plan;
use crate::report::Progress;

/// Place the sealed images, admit the main thread, and call Start.
///
/// Mapping and scheduling stay recorded on `progress` even when execution stops.
/// Reaching an entry address is not evidence that the game executed a frame.
pub fn run(
    loaded: &[LoadedModule],
    symbols: &SymbolTable,
    process: enter::Process,
    progress: &mut Progress,
    parameters: Option<cfg::SceneParams>,
) -> Result<(), Error> {
    let plan = Plan::from_loaded(loaded, symbols).map_err(Error::Boot)?;
    map::install(&process.space, loaded)?;
    if let Some(parameters) = parameters {
        crate::resolution::publish(&process.space, loaded, parameters)?;
    }
    progress.mapped = true;
    let scheduled = schedule::schedule(&process.space)?;
    progress.scheduled = true;
    progress.handle = scheduled.handle;
    let outcome = enter::enter(scheduled, plan, process).map_err(Error::Boot)?;
    progress.inits_done = outcome.inits_done;
    progress.nnmain_entered = outcome.nnmain_entered;
    outcome.result.map_err(Error::Boot)
}

pub(crate) mod report {
    //! Seal report and how far guest entry got.

    use std::io::{self, Write};
    use std::path::Path;

    use rt_module::{GuestAddr, LoadedModule};

    /// Steps completed before entry stopped.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Progress {
        pub mapped: bool,
        pub scheduled: bool,
        pub handle: u32,
        pub inits_done: bool,
        pub nnmain_entered: bool,
    }

    pub fn write(
        out: &mut dyn Write,
        dir: &Path,
        loaded: &[LoadedModule],
        progress: &Progress,
    ) -> Result<(), crate::error::Error> {
        write_report(out, dir, loaded, progress)
            .map_err(|err| crate::error::Error::Report(err.to_string()))
    }

    fn write_report(
        out: &mut dyn Write,
        dir: &Path,
        loaded: &[LoadedModule],
        progress: &Progress,
    ) -> io::Result<()> {
        writeln!(
            out,
            "sealed {} modules from {}",
            loaded.len(),
            dir.display()
        )?;
        for module in loaded {
            write_module(out, module)?;
        }
        if progress.mapped {
            writeln!(out, "guest modules mapped")?;
        }
        if progress.scheduled {
            writeln!(out, "main thread {:#x} scheduled", progress.handle)?;
        }
        if progress.inits_done {
            writeln!(out, "DT_INIT ran")?;
        }
        if progress.nnmain_entered {
            writeln!(out, "nnMain entered")?;
        }
        out.flush()
    }

    fn write_module(out: &mut dyn Write, module: &LoadedModule) -> io::Result<()> {
        let record = &module.module;
        write!(out, "{}", record.name)?;
        write!(out, " base={:#x}", record.base.get())?;
        write!(out, " size={:#x}", record.size)?;
        write!(out, " text_end={:#x}", record.text_end)?;
        write!(out, " data_off={:#x}", record.data_off)?;
        write!(out, " init=")?;
        write_addr(out, record.init)?;
        write!(out, " init_array=")?;
        write_addr(out, record.init_array)?;
        write!(out, " init_array_size={:#x}", record.init_array_size)?;
        write!(out, " ctor_flag=")?;
        write_addr(out, record.ctor_flag)?;
        writeln!(out)
    }

    fn write_addr(out: &mut dyn Write, addr: Option<GuestAddr>) -> io::Result<()> {
        match addr {
            Some(addr) => write!(out, "{:#x}", addr.get()),
            None => write!(out, "none"),
        }
    }
}

pub(crate) mod schedule {
    //! Admit the main guest thread and point its register file at that stack.
    //!
    //! `kern_main_thread` commits the top 1 MiB of the stack region, takes a core,
    //! and sets SP. `thr_new` sets `tpidr` and `tpidrro_el0`.

    use cpu::Cpu;
    use kernel::{Kernel, MAIN_STACK_BYTES, ThreadId};
    use memory::GuestAddr;

    use crate::error::Error;
    use crate::map::SharedSpace;

    /// Main thread after `spawn_main`.
    ///
    /// `kernel` owns the thread record for the rest of the call.
    pub struct Scheduled {
        #[allow(dead_code)]
        pub kernel: Kernel,
        #[allow(dead_code)]
        pub main: ThreadId,
        pub handle: u32,
        pub cpu: Cpu,
    }

    /// Commit the main stack and schedule the main thread on a core.
    pub fn schedule(space: &SharedSpace) -> Result<Scheduled, Error> {
        let mut memory = space.lock().map_err(|_| {
            Error::Memory(memory::Error::Host {
                what: "guest address-space lock poisoned",
                addr: 0,
                size: 0,
            })
        })?;
        let layout = memory.layout().map_err(Error::Memory)?;
        let region = layout.stack.base.get();
        let size = layout.stack.size;
        let base = region + size - MAIN_STACK_BYTES;
        memory
            .commit_stack(GuestAddr::new(base), MAIN_STACK_BYTES)
            .map_err(Error::Memory)?;
        drop(memory);
        let mut kernel = Kernel::with_memory(space.clone());
        let main = kernel.spawn_main(region, size).map_err(Error::Schedule)?;
        let thread = kernel.thread(main).map_err(Error::Schedule)?;
        if thread.current_core.is_none() {
            return Err(Error::Unscheduled);
        }
        let handle = thread.handle.raw();
        let cpu = cpu_for(thread);
        Ok(Scheduled {
            kernel,
            main,
            handle,
            cpu,
        })
    }

    fn cpu_for(thread: &kernel::GuestThread) -> Cpu {
        Cpu {
            x: [0; 32],
            sp: thread.stack_top,
            pc: 0,
            nzcv: 0,
            tpidr: thread.tls,
            tpidrro: thread.tlr,
            excl_addr: u64::MAX,
            excl_val: 0,
            thread: std::ptr::null_mut(),
            fpcr: 0,
            fpsr: 0,
            excl_val_hi: 0,
            guest_jumps: std::ptr::null_mut(),
            ..Cpu::new()
        }
    }
}

pub(crate) mod ticks {
    //! Guest virtual counter (`CNTVCT_EL0` and `CNTPCT_EL0`).
    //!
    //! This game's Switch 2 counter runs at 31.25 MHz. The value is time since the first read,
    //! scaled to that rate.

    use std::sync::OnceLock;
    use std::time::Instant;

    /// `runtime/main.c::rt_tick_hz` for oot-update (`rt_game_version == 0`).
    pub(crate) const HZ: u64 = 31_250_000;
    static START: OnceLock<Instant> = OnceLock::new();

    pub(crate) fn now() -> u64 {
        elapsed(START.get_or_init(Instant::now))
    }

    /// Observe the existing counter without establishing its epoch.
    pub(crate) fn observed() -> Option<u64> {
        START.get().map(elapsed)
    }

    fn elapsed(start: &Instant) -> u64 {
        let ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        (u128::from(ns) * u128::from(HZ) / 1_000_000_000) as u64
    }
}

pub(crate) mod profile_owner {
    //! A profile has one game or native inventory owner until its workers retire.
    use crate::fault::BootFault;
    use std::{
        fs::{File, OpenOptions},
        path::Path,
    };

    pub(crate) struct Lease {
        _file: File,
    }

    impl Lease {
        pub(crate) fn acquire(profile: &Path) -> Result<Self, BootFault> {
            let fail = |detail: String| BootFault::Graphics {
                detail: format!("profile ownership at {}: {detail}", profile.display()),
            };
            std::fs::create_dir_all(profile).map_err(|e| fail(e.to_string()))?;
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(profile.join("native-profile.lock"))
                .map_err(|e| fail(e.to_string()))?;
            file.try_lock().map_err(|error| {
                fail(format!(
                    "cannot acquire exclusive game/preparation lease: {error}"
                ))
            })?;
            // Keep the original inode. Removing the file would let a second owner
            // create another lock while this owner is still draining accepted work.
            Ok(Self { _file: file })
        }
    }
}

pub(crate) mod callbacks {
    //! The three callbacks `nn::init::Start` receives.
    //!
    //! The first records that the modules are linked. The second runs `DT_INIT`.
    //! The third means the guest asked to exit.

    use crate::active;
    use crate::ctors;
    use crate::fault::BootFault;

    pub(crate) extern "C" fn loader_ready(_cpu: *mut cpu::Cpu) {}

    pub(crate) extern "C" fn module_inits(cpu: *mut cpu::Cpu) {
        if !cpu.is_null() {
            ctors::run(cpu);
        }
    }

    pub(crate) extern "C" fn module_finis(_cpu: *mut cpu::Cpu) {
        active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(BootFault::Finalizers);
            }
        });
    }
}

pub(crate) mod bindings {
    //! Register host addresses before the loader writes symbol relocations.

    use host_cb::{HostEntry, HostRegistry};
    use rt_module::{GuestAddr, HostSymbol, RelocationBindings};

    use crate::callbacks;
    use crate::fault::BootFault;

    #[derive(Clone, Copy)]
    pub(crate) struct Rtld {
        pub ready: u64,
        pub inits: u64,
        pub finis: u64,
    }

    pub(crate) struct Bindings {
        pub registry: HostRegistry,
        pub rtld: Rtld,
        overrides: Vec<HostSymbol<'static>>,
    }

    impl Bindings {
        pub fn new(entries: &[HostEntry]) -> Result<Self, BootFault> {
            let registry = HostRegistry::new();
            let mut overrides = Vec::with_capacity(entries.len());
            for entry in entries {
                if overrides
                    .iter()
                    .any(|binding: &HostSymbol<'_>| binding.name == entry.name)
                {
                    return Err(BootFault::DuplicateOverride { name: entry.name });
                }
                let address = registry
                    .register(entry.name, entry.function)
                    .map_err(BootFault::Host)?;
                overrides.push(HostSymbol {
                    name: entry.name,
                    address: GuestAddr::new(address.get().get()),
                });
            }
            let rtld = Rtld {
                ready: registry
                    .register("<rtld loader_ready>", callbacks::loader_ready)
                    .map_err(BootFault::Host)?
                    .get()
                    .get(),
                inits: registry
                    .register("<rtld module_inits>", callbacks::module_inits)
                    .map_err(BootFault::Host)?
                    .get()
                    .get(),
                finis: registry
                    .register("<rtld module_finis>", callbacks::module_finis)
                    .map_err(BootFault::Host)?
                    .get()
                    .get(),
            };
            Ok(Self {
                registry,
                rtld,
                overrides,
            })
        }

        pub fn relocations(&self) -> RelocationBindings<'_> {
            RelocationBindings {
                overrides: &self.overrides,
                observers: &[],
            }
        }
    }
}

#[allow(unsafe_code)]
pub(crate) mod copy_calls {
    //! CPU visibility for imported libc copies, matching `nvn_api_core.c::ov_memcpy`.

    use host_cb::HostEntry;
    use memory::GuestAddr;

    use crate::{active, fault::BootFault};

    pub(crate) const OVERRIDES: &[HostEntry] = &[HostEntry {
        name: "memcpy",
        function: copy,
    }];

    extern "C" fn copy(cpu: *mut cpu::Cpu) {
        // SAFETY: native dispatch lends this callback its exclusive live CPU.
        let Some(cpu) = (unsafe { cpu.as_mut() }) else {
            return;
        };
        if active::with_rest(|rest| rest.error.is_some()) {
            return;
        }
        let (dst, src, size) = (cpu.x[0], cpu.x[1], cpu.x[2]);
        let result = checked_copy(dst, src, size).map_err(|detail| BootFault::Memory { detail });
        if result.is_ok() {
            cpu.x[0] = dst;
        }
        if let Err(error) = result {
            active::with_rest(|rest| {
                if rest.error.is_none() {
                    rest.error = Some(error);
                }
            });
        }
    }

    fn checked_copy(dst: u64, src: u64, size: u64) -> Result<(), memory::Error> {
        let space = active::with_rest(|rest| rest.space.clone());
        memory::CpuMemoryCopy::new(space, GuestAddr::new(dst), GuestAddr::new(src), size)?.execute()
    }
}
