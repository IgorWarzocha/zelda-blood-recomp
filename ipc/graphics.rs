//! Graphics host overrides from `runtime/ov_gfx.c`.

pub const SOURCES: &[&str] = &["runtime/ov_gfx.c"];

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

use crate::ResultCode;

/// Unknown display or layer (`VI_R_INVALID`).
pub const VI_INVALID: ResultCode = ResultCode(0xF601);
/// BT.2408 reference white written by `QueryDisplayHdrPaperWhite`.
pub const HDR_PAPER_WHITE_NITS: u16 = 203;
/// `QueryDisplayHdrStatus` writes HDR off and leaves the format untouched.
pub const HDR_ENABLED: u8 = 0;

/// Display, layer, and window identities. They are distinct and non-zero.
/// The C runtime stores them in 64-byte kernel blocks; callers only compare them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vi {
    ready: bool,
    display: u64,
    layer: u64,
    window: u64,
    vsync_event: u64,
}

impl Vi {
    pub fn install() -> Self {
        Self {
            ready: false,
            display: 0,
            layer: 0,
            window: 0,
            vsync_event: 0,
        }
    }

    pub fn initialize(&mut self) {
        if self.display == 0 {
            self.display = 1;
            self.layer = 2;
            self.window = 3;
        }
        self.ready = true;
    }

    pub fn display(&self) -> u64 {
        self.display
    }

    pub fn layer(&self) -> u64 {
        self.layer
    }

    pub fn window(&self) -> u64 {
        self.window
    }

    /// `has_out` is false when the guest pointer is null.
    pub fn open_default_display(&self, has_out: bool) -> Result<u64, ResultCode> {
        if !has_out || !self.ready {
            return Err(VI_INVALID);
        }
        Ok(self.display)
    }

    pub fn create_layer(&self, has_out: bool, display: u64) -> Result<u64, ResultCode> {
        if !has_out || !self.ready || display != self.display {
            return Err(VI_INVALID);
        }
        Ok(self.layer)
    }

    pub fn native_window(&self, has_out: bool, layer: u64) -> Result<u64, ResultCode> {
        if !has_out || !self.ready || layer != self.layer {
            return Err(VI_INVALID);
        }
        Ok(self.window)
    }

    /// Successful calls are the ones `gfx_vsync_bind` sees.
    pub fn vsync_event(&mut self, event: u64, display: u64) -> Result<(), ResultCode> {
        if event == 0 || !self.ready || display != self.display {
            return Err(VI_INVALID);
        }
        self.vsync_event = event;
        Ok(())
    }

    pub fn bound_vsync(&self) -> u64 {
        self.vsync_event
    }

    pub fn query_hdr_enabled(&self) -> u8 {
        HDR_ENABLED
    }

    pub fn query_hdr_paper_white(&self) -> u16 {
        HDR_PAPER_WHITE_NITS
    }

    pub fn query_vrr_supported(&self) -> u8 {
        0
    }

    /// `SetDisplayVrrCapability` and the layer HDR / swap-interval calls.
    pub fn accept(&self) -> ResultCode {
        ResultCode::OK
    }
}
