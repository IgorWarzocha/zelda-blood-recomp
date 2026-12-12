//! The image lock owns the original packed contents until installation succeeds.
use super::*;
use memory::GuestAddr;

pub(super) enum CpuSeed {
    Ram(Vec<u8>),
    Mapped(Box<nvn::tiling::PackedSeed>, bool),
    Zero,
}

const CHUNK: usize = 64 * 1024;

// Keep a zero prefix implicit. A nonzero chunk expands that prefix and
// captures the remaining suffix without ever rereading a guest byte.
fn capture_sparse(
    memory: &memory::AddressSpace,
    base: u64,
    len: usize,
) -> Result<CpuSeed, BootFault> {
    let size = len as u64;
    if !memory.readable(GuestAddr::new(base), size) {
        return Err(BootFault::Memory {
            detail: memory::Error::Unreadable { addr: base, size },
        });
    }
    let read = |offset: usize, out: &mut [u8]| {
        memory
            .read(GuestAddr::new(base + offset as u64), out)
            .map_err(|detail| BootFault::Memory { detail })
    };
    const ZERO: [u8; CHUNK] = [0; CHUNK];
    let mut scratch = vec![0; CHUNK];
    for offset in (0..len).step_by(CHUNK) {
        let n = CHUNK.min(len - offset);
        read(offset, &mut scratch[..n])?;
        if scratch[..n] != ZERO[..n] {
            let mut bytes = vec![0; len];
            bytes[offset..offset + n].copy_from_slice(&scratch[..n]);
            read(offset + n, &mut bytes[offset + n..])?;
            return Ok(CpuSeed::Ram(bytes));
        }
    }
    Ok(CpuSeed::Zero)
}

impl TextureBinding {
    pub(super) fn capture_cpu(
        &self,
        device: &nvn::Preparation,
        source: u64,
        native: nvn::TextureInfo,
        info: layout::FormatInfo,
        want_storage: bool,
    ) -> Result<CpuSeed, BootFault> {
        let base = add(source, self.storage - self.owner.pool.address)?;
        let len = length(self.layout.size)?;
        // The pool policy selects a capture strategy, never the contents.
        let sparse = len >= CHUNK
            && self.owner.pool.cpu().is_none()
            && info.block.width == 1
            && !info.stencil
            && !info.expand_rgb
            && info.conversion == layout::Conversion::None
            && native.samples == 1;
        let mut reservation = if sparse || self.owner.pool.is_virtual() {
            None
        } else {
            device
                .reserve_packed_texture_seed(native, &self.desc, &self.layout, len)
                .ok()
        };
        let memory = self
            .owner
            .space
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "memory" })?;
        if sparse {
            return capture_sparse(&memory, base, len);
        }
        let addr = GuestAddr::new(base);
        if let Some(slot) = reservation.take() {
            match slot.capture(|out| {
                let bytes = unsafe {
                    std::slice::from_raw_parts_mut(out.as_mut_ptr().cast::<u8>(), out.len())
                };
                memory.read(addr, bytes).ok().map(|()| &*bytes)
            }) {
                Ok(seed) => return Ok(CpuSeed::Mapped(Box::new(seed), want_storage)),
                Err(slot) => reservation = Some(slot),
            }
        }
        let mut bytes = vec![0; len];
        memory
            .read(addr, &mut bytes)
            .map_err(|detail| BootFault::Memory { detail })?;
        drop(memory);
        drop(reservation);
        Ok(CpuSeed::Ram(bytes))
    }

    pub(super) fn realize_seed(
        &self,
        device: &nvn::Preparation,
        seed: &CpuSeed,
        native: nvn::TextureInfo,
        info: layout::FormatInfo,
        want_storage: bool,
    ) -> Result<(nvn::Surface, bool), BootFault> {
        let _span = platform::frame_trace::Span::begin(
            "nvn_prepare_image_seed_producer",
            format_args!("packed_bytes={}", self.layout.size),
        );
        let surface = match seed {
            CpuSeed::Ram(bytes) => self.prepare_initial_surface(device, native, bytes, info)?,
            CpuSeed::Mapped(seed, storage) => {
                let surface = match device.create_captured_texture_seed(seed).map_err(fault)? {
                    Some(surface) => surface,
                    None => device
                        .prepare_initial_captured_texture(seed)
                        .map_err(fault)?,
                };
                return Ok((surface, *storage));
            }
            CpuSeed::Zero => match device
                .prepare_initial_zero_texture(native, &self.desc, &self.layout)
                .map_err(fault)?
            {
                Some(surface) => surface,
                None => self.prepare_initial_surface(
                    device,
                    native,
                    &vec![0; length(self.layout.size)?],
                    info,
                )?,
            },
        };
        Ok((surface, want_storage))
    }

    fn prepare_initial_surface(
        &self,
        device: &nvn::Preparation,
        native: nvn::TextureInfo,
        packed: &[u8],
        info: layout::FormatInfo,
    ) -> Result<nvn::Surface, BootFault> {
        if let Some(surface) = device
            .create_tiled_seed(native, &self.desc, &self.layout, packed)
            .map_err(fault)?
        {
            return Ok(surface);
        }
        let desc = &self.desc;
        if desc.samples > 1 {
            return Err(unsupported("nvnTexture", "multisample CPU upload"));
        }
        if info.depth && info.stencil {
            return Err(unsupported("nvnTexture", "packed depth/stencil CPU upload"));
        }
        device
            .prepare_initial_packed_texture(native, desc, &self.layout, packed)
            .map_err(fault)
    }
}
