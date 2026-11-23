//! A CPU texture seed owns the same packed bytes the eager path would read.
//! Captured input is neither raw-pool authority nor a descriptor/view owner.
use super::*;
use memory::{CpuSourceChanges, CpuSourceStamp, CpuWriteObservation, GuestAddr};
use std::sync::Mutex;

pub(in crate::graphics::guest_memory::texture) struct CpuSeed {
    key: Option<sharing::Key>,
    pub(in crate::graphics::guest_memory::texture) stamp: Option<CpuSourceStamp>,
    state: Mutex<SeedState>,
}

enum SeedState {
    Packed(Vec<u8>),
    Image(nvn::Surface),
}

pub(super) enum SeedResidency {
    Packed(u64),
    Image(u64),
}

impl CpuSeed {
    pub(super) fn residency(&self) -> Result<SeedResidency, BootFault> {
        Ok(match &*self.state.lock().map_err(fault)? {
            SeedState::Packed(bytes) => SeedResidency::Packed(bytes.len() as u64),
            SeedState::Image(surface) => SeedResidency::Image(surface.identity()),
        })
    }

    pub(super) fn realize(
        self: &Arc<Self>,
        owner: &TextureBinding,
        device: &nvn::Preparation,
    ) -> Result<nvn::Surface, BootFault> {
        let mut state = self.state.lock().map_err(fault)?;
        let bytes = match &*state {
            SeedState::Packed(bytes) => bytes,
            SeedState::Image(surface) => return Ok(surface.clone()),
        };
        let _span = platform::frame_trace::Span::begin(
            "nvn_prepare_image_seed_producer",
            format_args!("packed_bytes={}", bytes.len()),
        );
        let (native, info) = owner.native_texture()?;
        let surface = owner.prepare_initial_surface(device, native, bytes, info)?;
        owner.install_surface(&surface, false)?;
        *state = SeedState::Image(surface.clone());
        drop(state);
        self.publish(owner, &surface)?;
        Ok(surface)
    }

    fn publish(
        self: &Arc<Self>,
        owner: &TextureBinding,
        surface: &nvn::Surface,
    ) -> Result<(), BootFault> {
        if let Some(key) = self.key {
            owner
                .owner
                .shared
                .lock()
                .map_err(fault)?
                .publish_cpu(key, self, surface);
        }
        Ok(())
    }
}

impl TextureBinding {
    /// Capture before accepting the logical sampled view. A guarded range
    /// still needs the original import into the accepted alias plane.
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
        let mut memory = self
            .owner
            .space
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "memory" })?;
        if memory.cpu_guard().is_some_and(|g| g.overlaps(base, size)) {
            return Ok(false);
        }
        let key = self.share_key(device)?;
        let addr = GuestAddr::new(base);
        let len = length(size)?;
        let mut bytes = Vec::new();
        let mut stamp = None;
        let mut route = "guest-read";
        if let Some(key) = key
            && let Some(end) = base.checked_add(size)
        {
            let range = base..end;
            if let Some(source) = memory
                .cpu_source_observe(range.clone(), &mut CpuWriteObservation::default())
                .map_err(|detail| BootFault::Memory { detail })?
            {
                if let Some(found) = self
                    .owner
                    .shared
                    .lock()
                    .map_err(fault)?
                    .reuse(key, Some((source, range.clone())))
                {
                    match found {
                        sharing::Shared::Surface(image) => state.surface = Some(image),
                        sharing::Shared::Packed(seed) => state.captured = Some(seed),
                    }
                    return Ok(true);
                }
                let CpuSourceChanges::Whole(current) = source.changes(range, None) else {
                    unreachable!("first capture of this original image input")
                };
                stamp = Some(current);
                // Read from the checked original backing into owned spare
                // capacity. Shared pages need no guest PTE installation here.
                if source.append(addr, len, &mut bytes).is_ok() {
                    route = if source.diagnostic_mapping(base).3 {
                        "canonical-shared"
                    } else {
                        "canonical-direct"
                    };
                } else {
                    route = "guest-retry";
                }
            }
        }
        if bytes.len() != len {
            // The non-affine/untracked or failed canonical copy retains the
            // original checked guest read under the same address-space loan.
            bytes.resize(len, 0);
            memory
                .read(addr, &mut bytes)
                .map_err(|detail| BootFault::Memory { detail })?;
        }
        platform::frame_trace::event(
            "nvn_image_seed_capture",
            format_args!("route={route} bytes={size}"),
        );
        let seed = Arc::new(CpuSeed {
            key,
            stamp,
            state: Mutex::new(SeedState::Packed(bytes)),
        });
        if let Some(key) = key
            && seed.stamp.is_some()
        {
            self.owner
                .shared
                .lock()
                .map_err(fault)?
                .enroll_cpu(key, &seed);
        }
        state.captured = Some(seed);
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
        let mut subresources = Vec::new();
        for layer in 0..self.layout.layers {
            for level in 0..desc.level_count() {
                let g = self
                    .layout
                    .level_geometry(desc, level, layer)
                    .map_err(fault)?;
                let n = u64::from(g.row_bytes) * u64::from(g.rows) * u64::from(g.slices);
                let mut bytes = vec![0; length(n)?];
                self.layout
                    .detile(desc, level, layer, packed, &mut bytes, g.row_bytes as usize)
                    .map_err(fault)?;
                if info.expand_rgb {
                    let n = info.block.bytes as usize;
                    let mut converted = Vec::with_capacity(bytes.len() / n * (n + n / 3));
                    for texel in bytes.chunks_exact(n) {
                        converted.extend_from_slice(texel);
                        converted.extend_from_slice(&[0; 4][..n / 3]);
                    }
                    bytes = converted;
                } else if info.conversion == layout::Conversion::Depth24ToFloat {
                    for texel in bytes.chunks_exact_mut(4) {
                        let bits = u32_at(texel, 0) & 0x00ff_ffff;
                        texel.copy_from_slice(&(bits as f32 / 16_777_215.0).to_le_bytes());
                    }
                }
                subresources.push((layer, level, bytes));
            }
        }
        let uploads: Vec<_> = subresources
            .iter()
            .map(|(layer, level, bytes)| nvn::TextureUpload {
                level: *level,
                layer: *layer,
                extent: extent(desc, *level),
                aspects: aspect(info),
                bytes,
            })
            .collect();
        device
            .prepare_initial_texture(native, &uploads)
            .map_err(fault)
    }
}
