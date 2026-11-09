use crate::Error;

/// Guest function pointers for `nv::SetGraphicsAllocator`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Allocator {
    pub alloc: u64,
    pub free: u64,
    pub realloc: u64,
    pub user: u64,
}

/// State `ov_nv_state` exposes to the NVN layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NvState {
    pub graphics: Allocator,
    pub devtools: Allocator,
    pub memory: u64,
    pub memory_size: u64,
    pub initialized: bool,
}

/// One `nvnBootstrapLoader` answer. `ends_boot` is the first call while boot tracing is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bootstrap {
    pub address: u64,
    pub ends_boot: bool,
}

/// `nv` allocator callbacks, work memory, and the bootstrap loader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nv {
    state: NvState,
    bootstrap_first: bool,
}

impl Nv {
    pub fn install() -> Self {
        Self {
            state: NvState::default(),
            bootstrap_first: true,
        }
    }

    pub fn state(&self) -> &NvState {
        &self.state
    }

    pub fn set_graphics_allocator(&mut self, allocator: Allocator) {
        self.state.graphics = allocator;
    }

    pub fn set_devtools_allocator(&mut self, allocator: Allocator) {
        self.state.devtools = allocator;
    }

    /// Both zero is the Bananza case. Exactly one zero stops the process.
    pub fn initialize_graphics(&mut self, memory: u64, size: u64) -> Result<(), Error> {
        if (memory == 0) != (size == 0) {
            return Err(Error::Fatal(
                "nv::InitializeGraphics: work memory and size must both be set or both be zero",
            ));
        }
        self.state.memory = memory;
        self.state.memory_size = size;
        self.state.initialized = true;
        Ok(())
    }

    /// `nv::InitCheck` does not fail on its own. The host flag is the record above.
    pub fn init_check(&self) {}

    /// A null guest name is looked up as `"(null)"`.
    pub fn bootstrap_loader(
        &mut self,
        name: Option<&str>,
        boot_trace: bool,
        lookup: impl FnOnce(&str) -> u64,
    ) -> Bootstrap {
        let key = name.unwrap_or("(null)");
        let ends_boot = boot_trace && self.bootstrap_first;
        self.bootstrap_first = false;
        Bootstrap {
            address: lookup(key),
            ends_boot,
        }
    }
}
