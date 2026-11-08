//! Selected-frame GPU dump from `runtime/vk_dump.c`.
//!
//! A request names either a present span or a world-clock threshold, then either
//! attachment capture or a geometry selector. Image files and byte copies are
//! not wired. Output toggles (alpha, raw depth, uniform blocks) stay with the writer.

use crate::{Error, PresentFrame};

/// Guest address named by a geometry depth selector.
///
/// Same notion as the loader's guest address. Capture does not depend on that crate.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestAddr(u64);

impl GuestAddr {
    pub const fn new(addr: u64) -> Self {
        Self(addr)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// SPIR-V hash used to choose a fragment draw.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ShaderHash(u64);

impl ShaderHash {
    pub const fn new(hash: u64) -> Self {
        Self(hash)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Consecutive present intervals. `count` is 1..=8 (`TOTK_DUMP_FRAMES`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct PresentSpan {
    first: PresentFrame,
    count: u8,
}

impl PresentSpan {
    pub const fn new(first: PresentFrame, count: u8) -> Option<Self> {
        if count >= 1 && count <= 8 {
            Some(Self { first, count })
        } else {
            None
        }
    }

    pub const fn first(self) -> PresentFrame {
        self.first
    }

    pub const fn count(self) -> u8 {
        self.count
    }
}

/// Which present interval to capture. The two arms cannot be combined.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum DumpWindow {
    Presents(PresentSpan),
    /// World-clock seconds. Capture starts at the next complete present after this.
    WorldSeconds(u32),
}

/// One fragment-shader draw inside a geometry selector. `ordinal` is one-based.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct FragmentDraw {
    shader: ShaderHash,
    ordinal: u32,
}

impl FragmentDraw {
    pub const fn new(shader: ShaderHash, ordinal: u32) -> Option<Self> {
        if ordinal == 0 {
            None
        } else {
            Some(Self { shader, ordinal })
        }
    }

    pub const fn shader(self) -> ShaderHash {
        self.shader
    }

    pub const fn ordinal(self) -> u32 {
        self.ordinal
    }
}

/// Depth address and up to three fragment draws. At least one selector is required.
/// Camera provenance also requires a fragment draw.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct GeometrySelector {
    depth: Option<GuestAddr>,
    fragment: [Option<FragmentDraw>; 3],
    camera_provenance: bool,
}

impl GeometrySelector {
    pub const fn new(
        depth: Option<GuestAddr>,
        fragment: [Option<FragmentDraw>; 3],
        camera_provenance: bool,
    ) -> Option<Self> {
        let any_fragment = fragment[0].is_some() || fragment[1].is_some() || fragment[2].is_some();
        if depth.is_none() && !any_fragment {
            return None;
        }
        if camera_provenance && !any_fragment {
            return None;
        }
        Some(Self {
            depth,
            fragment,
            camera_provenance,
        })
    }

    pub const fn depth(self) -> Option<GuestAddr> {
        self.depth
    }

    pub const fn fragment(self) -> [Option<FragmentDraw>; 3] {
        self.fragment
    }

    pub const fn camera_provenance(self) -> bool {
        self.camera_provenance
    }
}

/// What the dump retains for its window.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CaptureBody {
    /// Colour, depth, and storage images for the window.
    Targets,
    Geometry(GeometrySelector),
}

/// Armed dump. Present accounting is not wired.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Request {
    window: DumpWindow,
    body: CaptureBody,
}

impl Request {
    pub const fn new(window: DumpWindow, body: CaptureBody) -> Self {
        Self { window, body }
    }

    pub const fn window(self) -> DumpWindow {
        self.window
    }

    pub const fn body(self) -> CaptureBody {
        self.body
    }

    pub const fn on_present(self, frame: PresentFrame) -> Result<Self, Error> {
        let _frame = (self.window, self.body, frame);
        Err(Error::Unimplemented)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> PresentFrame {
        PresentFrame::new(10)
    }

    #[test]
    fn present_span_is_one_to_eight_frames() {
        assert!(PresentSpan::new(frame(), 0).is_none());
        assert_eq!(PresentSpan::new(frame(), 1).unwrap().count(), 1);
        assert_eq!(PresentSpan::new(frame(), 8).unwrap().count(), 8);
        assert!(PresentSpan::new(frame(), 9).is_none());
    }

    #[test]
    fn fragment_ordinal_is_one_based() {
        let shader = ShaderHash::new(1);
        assert!(FragmentDraw::new(shader, 0).is_none());
        assert_eq!(FragmentDraw::new(shader, 2).unwrap().ordinal(), 2);
    }

    #[test]
    fn geometry_needs_a_selector_and_provenance_needs_a_fragment() {
        let depth = Some(GuestAddr::new(0x1000));
        let draw = FragmentDraw::new(ShaderHash::new(7), 1);
        let none = [None, None, None];
        assert!(GeometrySelector::new(None, none, false).is_none());
        assert!(GeometrySelector::new(depth, none, true).is_none());
        assert!(GeometrySelector::new(depth, none, false).is_some());
        assert!(GeometrySelector::new(None, [draw, None, None], true).is_some());
    }
}
