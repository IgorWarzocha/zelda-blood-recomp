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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_follow_the_c_checks() {
        let mut vi = Vi::install();
        assert_eq!(vi.open_default_display(true), Err(VI_INVALID));
        vi.initialize();
        let display = vi.open_default_display(true).unwrap();
        assert_eq!(vi.open_default_display(false), Err(VI_INVALID));
        assert_eq!(vi.create_layer(true, display + 1), Err(VI_INVALID));
        let layer = vi.create_layer(true, display).unwrap();
        assert_eq!(vi.native_window(true, display), Err(VI_INVALID));
        let window = vi.native_window(true, layer).unwrap();
        assert_ne!(display, 0);
        assert_ne!(display, layer);
        assert_ne!(layer, window);
        vi.initialize();
        assert_eq!(vi.open_default_display(true).unwrap(), display);
        assert_eq!(vi.vsync_event(0, display), Err(VI_INVALID));
        assert_eq!(vi.vsync_event(0x40, layer), Err(VI_INVALID));
        assert!(vi.vsync_event(0x40, display).is_ok());
        assert_eq!(vi.bound_vsync(), 0x40);
    }

    #[test]
    fn hdr_and_vrr_match_the_fixed_host() {
        let vi = Vi::install();
        assert_eq!(vi.query_hdr_enabled(), 0);
        assert_eq!(vi.query_hdr_paper_white(), 203);
        assert_eq!(vi.query_vrr_supported(), 0);
        assert_eq!(vi.accept(), ResultCode::OK);
    }
}
