use super::*;
use nvn::abi::ImageAspectFlags as Aspect;

/// One Vulkan aspect owns only its original guest texel bytes. Padding and a
/// packed neighbour aspect are not part of the publication.
#[derive(Clone, Copy)]
pub(in crate::graphics::guest_memory) struct Packing {
    raw: usize,
    native: usize,
    offset: usize,
    bytes: usize,
    depth24: bool,
}

impl Packing {
    pub const DIRECT: Self = Self::new(1, 1, 0, 1, false);

    const fn new(raw: usize, native: usize, offset: usize, bytes: usize, depth24: bool) -> Self {
        Self {
            raw,
            native,
            offset,
            bytes,
            depth24,
        }
    }

    pub(super) fn new_image(desc: &TexDesc, aspects: Aspect) -> Result<Self, BootFault> {
        use guest_layout::Conversion::{Depth24Stencil8ToFloat, Depth24ToFloat};
        if (0x79..=0x94).contains(&desc.format) {
            return Err(unsupported(
                "GPU-produced CPU-visible NVN texture",
                "ASTC inverse encoding",
            ));
        }
        let info = guest_layout::format_info(desc.format).map_err(fault)?;
        let raw = info.block.bytes as usize;
        Ok(match aspects {
            Aspect::DEPTH if matches!(info.conversion, Depth24ToFloat | Depth24Stencil8ToFloat) => {
                Self::new(4, 4, 0, 3, true)
            }
            Aspect::DEPTH if info.depth && info.stencil => Self::new(raw, 4, 0, 4, false),
            Aspect::STENCIL if info.depth && info.stencil => {
                Self::new(raw, 1, if raw == 4 { 3 } else { 4 }, 1, false)
            }
            Aspect::COLOR if info.expand_rgb => Self::new(raw, raw + raw / 3, 0, raw, false),
            Aspect::COLOR | Aspect::DEPTH | Aspect::STENCIL => Self::DIRECT,
            _ => return Err(fault("NVN image publication requires one aspect")),
        })
    }

    pub fn direct(self) -> bool {
        self.bytes == self.raw && self.raw == self.native && !self.depth24
    }

    pub fn native_bytes(self, raw: usize) -> usize {
        raw / self.raw * self.native
    }

    pub(super) fn owned(self, range: Range<usize>, mut visit: impl FnMut(Range<usize>)) {
        if self.bytes == self.raw {
            visit(range);
            return;
        }
        let mut pixel = range.start / self.raw * self.raw;
        while pixel < range.end {
            let start = range.start.max(pixel + self.offset);
            let end = range.end.min(pixel + self.offset + self.bytes);
            if start < end {
                visit(start..end);
            }
            pixel += self.raw;
        }
    }

    pub fn append(self, native: &[u8], raw: &mut Vec<u8>) {
        if self.direct() {
            raw.extend_from_slice(native);
            return;
        }
        debug_assert_eq!(native.len() % self.native, 0);
        let start = raw.len();
        raw.resize(start + native.len() / self.native * self.raw, 0);
        for (source, texel) in native
            .chunks_exact(self.native)
            .zip(raw[start..].chunks_exact_mut(self.raw))
        {
            let out = &mut texel[self.offset..self.offset + self.bytes];
            if self.depth24 {
                let value = f32::from_bits(u32_at(source, 0));
                let packed = (f64::from(value).clamp(0., 1.) * 16_777_215.).round() as u32;
                out.copy_from_slice(&packed.to_le_bytes()[..3]);
            } else {
                out.copy_from_slice(&source[..self.bytes]);
            }
        }
    }
}
