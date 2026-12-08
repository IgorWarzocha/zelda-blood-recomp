//! A CPU texture seed owns the same packed bytes the eager path would read.
use super::*;
use memory::GuestAddr;
use std::sync::Mutex;

pub(in crate::graphics::guest_memory::texture) struct CpuSeed {
    mapped_storage: bool,
    state: Mutex<SeedState>,
}

enum SeedState {
    Packed(Packed),
    Image(nvn::Surface, bool),
}

enum Packed {
    Ram(Vec<u8>),
    Mapped(nvn::tiling::PackedSeed),
}

impl Packed {
    fn source_len(&self) -> u64 {
        match self {
            Self::Ram(bytes) => bytes.len() as u64,
            Self::Mapped(seed) => seed.bytes().len() as u64,
        }
    }
}

impl CpuSeed {
    pub(super) fn realize(
        self: &Arc<Self>,
        owner: &TextureBinding,
        device: &nvn::Preparation,
    ) -> Result<(nvn::Surface, bool), BootFault> {
        let mut state = self.state.lock().map_err(fault)?;
        let packed = match &*state {
            SeedState::Packed(packed) => packed,
            SeedState::Image(surface, has_storage) => return Ok((surface.clone(), *has_storage)),
        };
        let _span = platform::frame_trace::Span::begin(
            "nvn_prepare_image_seed_producer",
            format_args!("packed_bytes={}", packed.source_len()),
        );
        let (surface, has_storage) = match packed {
            Packed::Ram(bytes) => {
                let want_storage = owner.is_storage();
                let (native, info) = owner.native_texture_with_storage(want_storage)?;
                (
                    owner.prepare_initial_surface(device, native, bytes, info)?,
                    want_storage,
                )
            }
            Packed::Mapped(seed) => (mapped_surface(device, seed)?, self.mapped_storage),
        };
        owner.install_surface(&surface)?;
        *state = SeedState::Image(surface.clone(), has_storage);
        Ok((surface, has_storage))
    }
}

fn mapped_surface(
    device: &nvn::Preparation,
    seed: &nvn::tiling::PackedSeed,
) -> Result<nvn::Surface, BootFault> {
    if let Some(surface) = device.create_captured_texture_seed(seed).map_err(fault)? {
        return Ok(surface);
    }
    device.prepare_initial_captured_texture(seed).map_err(fault)
}

impl TextureBinding {
    pub(super) fn capture_cpu(
        &self,
        device: &nvn::Preparation,
        state: &mut State,
    ) -> Result<bool, BootFault> {
        if state.captured.is_some() || state.surface.is_some() {
            return Ok(true);
        }
        let Some(source) = self.owner.pool.source else {
            return Err(fault("NVN CPU image capture without CPU storage"));
        };
        let base = add(source, self.storage - self.owner.pool.address)?;
        let size = self.layout.size;
        let want_storage = self.is_storage();
        let mut reservation = (|| {
            if self.owner.pool.is_virtual() {
                return Err("virtual");
            }
            let (native, _) = self
                .native_texture_with_storage(want_storage)
                .map_err(|_| "geometry")?;
            device.reserve_packed_texture_seed(
                native,
                &self.desc,
                &self.layout,
                usize::try_from(size).map_err(|_| "size")?,
            )
        })()
        .map(Some);
        let memory = self
            .owner
            .space
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "memory" })?;
        let addr = GuestAddr::new(base);
        let len = length(size)?;
        let mut mapped = None;
        if let Ok(Some(slot)) = reservation.as_mut().map(Option::take) {
            match slot.capture(|out| {
                let bytes = unsafe {
                    std::slice::from_raw_parts_mut(out.as_mut_ptr().cast::<u8>(), out.len())
                };
                memory.read(addr, bytes).ok().map(|()| &*bytes)
            }) {
                Ok(seed) => mapped = Some(seed),
                Err(slot) => reservation = Ok(Some(slot)),
            }
        }
        let packed = if let Some(mapped) = mapped {
            Packed::Mapped(mapped)
        } else {
            let mut bytes = vec![0; len];
            memory
                .read(addr, &mut bytes)
                .map_err(|detail| BootFault::Memory { detail })?;
            Packed::Ram(bytes)
        };
        drop(memory);
        drop(reservation);
        state.captured = Some(Arc::new(CpuSeed {
            mapped_storage: want_storage,
            state: Mutex::new(SeedState::Packed(packed)),
        }));
        Ok(true)
    }
}

impl TextureBinding {
    pub(super) fn prepare_initial_surface(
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
