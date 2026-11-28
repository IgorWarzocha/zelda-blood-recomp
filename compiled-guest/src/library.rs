use crate::{Host, ImagePatch, RunError, abi, callback};
use cpu::Cpu;
use std::{
    ffi::{CStr, CString, c_void},
    os::unix::ffi::OsStrExt,
    path::Path,
};

#[derive(Clone, Debug)]
pub struct Module {
    pub name: String,
    pub base: u64,
    pub size: u64,
    pub function_count: u64,
}

#[derive(Clone, Debug)]
pub struct FileHash {
    pub name: String,
    pub sha256: String,
}

/// One generated-code library. Shared tables are immutable; active execution
/// state is C thread-local, not stored in this handle.
pub struct NativeGuest {
    pub(crate) handle: *mut c_void,
    enter: abi::Enter,
    enter_leased: Option<abi::EnterLeased>,
    enter_resolved: Option<abi::EnterResolved>,
    modules: Vec<Module>,
    hashes: Vec<FileHash>,
    patches: Vec<ImagePatch>,
    tick_hz: u64,
    stop: std::sync::atomic::AtomicU32,
    pub(crate) fibers: crate::fiber::Api,
}

// dlopen handles and immutable function tables can be used on different OS threads.
unsafe impl Send for NativeGuest {}
unsafe impl Sync for NativeGuest {}

impl NativeGuest {
    /// # Safety
    /// The library must be trusted output of this crate's builder. Loading an
    /// arbitrary shared object executes native code before ABI validation.
    pub unsafe fn load(path: &Path) -> Result<Self, RunError> {
        let name = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| RunError::Load("library path contains NUL".into()))?;
        let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            return Err(loader_error());
        }
        let result = unsafe { Self::from_handle(handle) };
        if result.is_err() {
            unsafe { libc::dlclose(handle) };
        }
        result
    }

    unsafe fn from_handle(handle: *mut c_void) -> Result<Self, RunError> {
        let describe = unsafe { symbol(handle, c"cg_describe")? };
        // This additional entry opts into the fused callback protocol without
        // changing Cpu/Call or making old loaders send it to an old callback.
        let fused = unsafe { libc::dlsym(handle, c"cg_enter_fused".as_ptr()) };
        let enter = if fused.is_null() {
            unsafe { symbol(handle, c"cg_enter")? }
        } else {
            fused
        };
        // This optional entry adds a capability argument without extending
        // Call or changing the protocol of an already accepted guest library.
        let leased = unsafe { libc::dlsym(handle, c"cg_enter_leased".as_ptr()) };
        let resolved = unsafe { libc::dlsym(handle, c"cg_enter_resolved".as_ptr()) };
        let describe = unsafe { std::mem::transmute::<*mut c_void, abi::Describe>(describe) };
        let pointer = unsafe { describe() };
        if pointer.is_null() {
            return Err(RunError::Load("missing ABI descriptor".into()));
        }
        // Read only the common prefix before borrowing the versioned record.
        if !matches!(
            unsafe { std::ptr::addr_of!((*pointer).version).read() },
            3 | abi::VERSION
        ) {
            return Err(RunError::Load(
                "incompatible compiled guest ABI version".into(),
            ));
        }
        let descriptor = unsafe { pointer.as_ref() }
            .ok_or_else(|| RunError::Load("missing ABI descriptor".into()))?;
        if !matches!(descriptor.version, 3 | abi::VERSION)
            || descriptor.cpu_size as usize != size_of::<Cpu>()
            || descriptor.cpu_align as usize != align_of::<Cpu>()
            || !(1..=16).contains(&descriptor.module_count)
            || descriptor.modules.is_null()
            || !(1..=32).contains(&descriptor.hash_count)
            || descriptor.hashes.is_null()
            || descriptor.patch_count > 1_000_000
            || (descriptor.patch_count != 0 && descriptor.patches.is_null())
            || !(1..=u64::from(u32::MAX)).contains(&descriptor.tick_hz)
        {
            return Err(RunError::Load("incompatible compiled guest ABI".into()));
        }
        let raw = unsafe {
            std::slice::from_raw_parts(descriptor.modules, descriptor.module_count as usize)
        };
        let mut modules = Vec::new();
        for module in raw {
            if module.name.is_null()
                || module.size == 0
                || module.count == 0
                || module.base.checked_add(module.size).is_none()
            {
                return Err(RunError::Load("invalid module descriptor".into()));
            }
            modules.push(Module {
                name: unsafe { CStr::from_ptr(module.name) }
                    .to_string_lossy()
                    .into_owned(),
                base: module.base,
                size: module.size,
                function_count: module.count,
            });
        }
        let raw = unsafe { std::slice::from_raw_parts(descriptor.hashes, descriptor.hash_count) };
        let mut hashes = Vec::new();
        for hash in raw {
            if hash.name.is_null() || hash.sha256.is_null() {
                return Err(RunError::Load("invalid ExeFS hash descriptor".into()));
            }
            hashes.push(FileHash {
                name: unsafe { CStr::from_ptr(hash.name) }
                    .to_string_lossy()
                    .into_owned(),
                sha256: unsafe { CStr::from_ptr(hash.sha256) }
                    .to_string_lossy()
                    .into_owned(),
            });
        }
        let patches = if descriptor.patch_count == 0 {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(descriptor.patches, descriptor.patch_count) }
                .to_vec()
        };
        let mut addresses = std::collections::HashSet::new();
        for patch in &patches {
            if patch.address & 3 != 0
                || !addresses.insert(patch.address)
                || !modules.iter().any(|module| {
                    patch.address >= module.base
                        && patch
                            .address
                            .checked_add(4)
                            .is_some_and(|end| end <= module.base + module.size)
                })
            {
                return Err(RunError::Load(
                    "invalid or duplicate image patch address".into(),
                ));
            }
        }
        Ok(Self {
            handle,
            enter: unsafe { std::mem::transmute::<*mut c_void, abi::Enter>(enter) },
            enter_leased: (!leased.is_null())
                .then(|| unsafe { std::mem::transmute::<*mut c_void, abi::EnterLeased>(leased) }),
            enter_resolved: (!resolved.is_null()).then(|| unsafe {
                std::mem::transmute::<*mut c_void, abi::EnterResolved>(resolved)
            }),
            modules,
            hashes,
            patches,
            tick_hz: descriptor.tick_hz,
            stop: std::sync::atomic::AtomicU32::new(0),
            fibers: unsafe { crate::fiber::Api::load(handle)? },
        })
    }

    pub fn modules(&self) -> &[Module] {
        &self.modules
    }

    /// Try the exact ordered ELF's profile-qualified RX prefix before publication.
    ///
    /// # Safety
    /// This must run at startup, before any thread or alias of this handle can
    /// execute or alter the DSO. The trusted backing file must remain immutable.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub unsafe fn prepare_hot_text(
        &mut self,
        dso: &Path,
        profile: &Path,
        hash: impl FnOnce(&Path) -> std::io::Result<String>,
        headroom: impl Fn() -> Option<u64>,
    ) -> Result<(), RunError> {
        let describe = unsafe { symbol(self.handle, c"cg_describe")? };
        unsafe { crate::hot_text::prepare(dso, profile, describe.addr(), hash, headroom) }
    }

    /// Hashes pinned by the generated-code build. Validate every file before enter.
    pub fn expected_hashes(&self) -> &[FileHash] {
        &self.hashes
    }

    /// Validate every original word, then apply all replacements before sealing.
    pub fn image_patches(&self) -> &[ImagePatch] {
        &self.patches
    }

    pub fn tick_hz(&self) -> u64 {
        self.tick_hz
    }

    /// All threads stop at their next dispatch, spin, SVC, or counter callback.
    pub fn request_stop(&self, code: u32) {
        self.stop
            .store(code.max(1), std::sync::atomic::Ordering::Relaxed);
    }

    /// Exclusive access ensures no active enter call can race a reset.
    pub fn clear_stop(&mut self) {
        *self.stop.get_mut() = 0;
    }

    /// Run one guest call until return, stop, or fault. `overrides` is a strictly
    /// increasing list of guest addresses whose dispatch must go to HostCall.
    /// Host-window entries automatically go to HostCall.
    ///
    /// # Safety
    /// All guest addresses touched by native instructions must be mapped with
    /// the required permissions for the entire call. `overrides` must be
    /// strictly increasing (as produced by `HostRegistry::addresses`). Each
    /// active call needs its own Cpu. Host callbacks must not resume an outer
    /// C continuation. The mapped images must match modules() and every
    /// expected_hashes() file, with all image_patches() applied after
    /// relocation and before sealing. Guest memory faults are native process
    /// faults, not catchable RunErrors.
    pub unsafe fn enter<H: Host>(
        &self,
        cpu: &mut Cpu,
        entry: u64,
        overrides: &[u64],
        host: &mut H,
    ) -> Result<u64, RunError> {
        debug_assert!(
            overrides.windows(2).all(|pair| pair[0] < pair[1]),
            "overrides must be strictly sorted"
        );
        let services = host.integer_services();
        let mut call = abi::Call {
            cpu,
            entry,
            overrides: overrides.as_ptr(),
            override_count: overrides.len(),
            stop: &self.stop,
            context: std::ptr::from_mut(host).cast(),
            callback: callback::invoke::<H>,
            reply: abi::Reply::default(),
            ticks: services.map(|s| s.ticks),
            tick_hz: services.map(|s| s.tick_hz),
            pacga: services.map(|s| s.pacga),
        };
        if let (Some(enter), Some(recorder)) = (self.enter_resolved, host.recorder_service()) {
            unsafe {
                enter(
                    &mut call,
                    host.lease_service().map(|s| s.invoke),
                    &raw const recorder,
                )
            };
        } else {
            match (self.enter_leased, host.lease_service()) {
                (Some(enter), Some(service)) => unsafe { enter(&mut call, Some(service.invoke)) },
                _ => unsafe { (self.enter)(&mut call) },
            }
        }
        match call.reply.kind {
            0 => Ok(call.reply.value),
            1 => Err(RunError::Stopped(call.reply.code)),
            _ => {
                let end = call
                    .reply
                    .message
                    .iter()
                    .position(|&b| b == 0)
                    .unwrap_or(256);
                Err(RunError::Fault {
                    pc: call.reply.value,
                    detail: String::from_utf8_lossy(&call.reply.message[..end]).into_owned(),
                })
            }
        }
    }
}

impl Drop for NativeGuest {
    fn drop(&mut self) {
        unsafe { libc::dlclose(self.handle) };
    }
}

pub(crate) unsafe fn symbol(handle: *mut c_void, name: &CStr) -> Result<*mut c_void, RunError> {
    let address = unsafe { libc::dlsym(handle, name.as_ptr()) };
    if address.is_null() {
        Err(loader_error())
    } else {
        Ok(address)
    }
}

fn loader_error() -> RunError {
    let error = unsafe { libc::dlerror() };
    RunError::Load(if error.is_null() {
        "dynamic loader failed without a diagnostic".into()
    } else {
        unsafe { CStr::from_ptr(error) }
            .to_string_lossy()
            .into_owned()
    })
}
