//! A CPU texture seed owns the same packed bytes the eager path would read.
//! Captured input is neither raw-pool authority nor a descriptor/view owner.
use super::sampled_history::History;
use super::*;
use memory::{CpuSourceChanges, CpuSourceStamp, CpuWriteObservation, GuestAddr};
use std::sync::Mutex;

pub(in crate::graphics::guest_memory::texture) struct CpuSeed {
    key: Option<sharing::Key>,
    pub(in crate::graphics::guest_memory::texture) stamp: Option<CpuSourceStamp>,
    state: Mutex<SeedState>,
}

enum SeedState {
    Packed(Packed),
    Image(nvn::Surface),
}

enum Packed {
    Ram(Vec<u8>),
    Mapped(nvn::tiling::PackedSeed),
    History(Box<History>),
}

impl Packed {
    fn packed_len(&self) -> u64 {
        match self {
            Self::Ram(bytes) => bytes.len() as u64,
            Self::Mapped(seed) => seed.bytes().len() as u64,
            Self::History(_) => 0,
        }
    }

    fn source_len(&self) -> u64 {
        match self {
            Self::History(history) => history.bytes(),
            _ => self.packed_len(),
        }
    }
}

pub(super) enum SeedResidency {
    Packed(u64),
    History(u64),
    Image(u64),
}

impl CpuSeed {
    pub(super) fn history(history: History) -> Self {
        Self {
            key: None,
            stamp: None,
            state: Mutex::new(SeedState::Packed(Packed::History(Box::new(history)))),
        }
    }

    pub(super) fn residency(&self) -> Result<SeedResidency, BootFault> {
        Ok(match &*self.state.lock().map_err(fault)? {
            SeedState::Packed(Packed::History(history)) => {
                SeedResidency::History(history.retained_len())
            }
            SeedState::Packed(packed) => SeedResidency::Packed(packed.packed_len()),
            SeedState::Image(surface) => SeedResidency::Image(surface.identity()),
        })
    }

    pub(super) fn realize(
        self: &Arc<Self>,
        owner: &TextureBinding,
        device: &nvn::Preparation,
    ) -> Result<nvn::Surface, BootFault> {
        let mut state = self.state.lock().map_err(fault)?;
        let packed = match &*state {
            SeedState::Packed(packed) => packed,
            SeedState::Image(surface) => return Ok(surface.clone()),
        };
        let _span = platform::frame_trace::Span::begin(
            "nvn_prepare_image_seed_producer",
            format_args!("packed_bytes={}", packed.source_len()),
        );
        let surface = match packed {
            Packed::Ram(bytes) => {
                let (native, info) = owner.native_texture()?;
                owner.prepare_initial_surface(device, native, bytes, info)?
            }
            Packed::Mapped(seed) => mapped_surface(device, seed)?,
            Packed::History(history) => {
                let (native, info) = owner.native_texture()?;
                let mut error = None;
                let (seed, placement) = match device.reserve_packed_texture_seed(
                    native.clone(),
                    &owner.desc,
                    &owner.layout,
                    length(history.bytes())?,
                ) {
                    Ok(slot) => {
                        let seed = slot.capture(|out| match history.fill(out) {
                            Ok(bytes) => Some(bytes),
                            Err(failure) => {
                                error = Some(failure);
                                None
                            }
                        });
                        let placement = if seed.is_some() {
                            "mapped"
                        } else {
                            "seed-commit"
                        };
                        (seed, placement)
                    }
                    Err(reason) => (None, reason),
                };
                if let Some(failure) = error {
                    return Err(failure);
                }
                if let Some(seed) = seed {
                    history.report_read("mapped", placement);
                    mapped_surface(device, &seed)?
                } else {
                    let bytes = history.read()?;
                    history.report_read("ram", placement);
                    owner.prepare_initial_surface(device, native, &bytes, info)?
                }
            }
        };
        owner.install_surface(&surface, false)?;
        platform::frame_trace::event(
            "nvn_image_seed_realized",
            format_args!(
                "seed={:p} image={:x} bytes={}",
                Arc::as_ptr(self),
                surface.identity(),
                packed.source_len(),
            ),
        );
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
        // Optional storage only. Reserve outside SharedSpace so allocation,
        // placement and Vulkan mapping cannot extend the canonical read loan.
        // Geometry/fallback faults still belong to the original use.
        let mut reservation = (|| {
            if self.owner.pool.is_virtual() {
                return Err("virtual");
            }
            let (native, _) = self.native_texture().map_err(|_| "geometry")?;
            device.reserve_packed_texture_seed(
                native,
                &self.desc,
                &self.layout,
                usize::try_from(size).map_err(|_| "size")?,
            )
        })()
        .map(Some);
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
        let mut mapped = None;
        let mut stamp = None;
        let mut route = "guest-read";
        let mut capture_decline = reservation.as_ref().err().copied().unwrap_or("untracked");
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
                // Capture at the original checked cut into the final upload
                // slot where offered, otherwise the ordinary RAM snapshot.
                if let Ok(Some(slot)) = reservation.as_mut().map(Option::take) {
                    match slot.capture(|out| source.capture(addr, out).ok()) {
                        Ok(seed) => {
                            mapped = Some(seed);
                            capture_decline = "none";
                        }
                        Err(slot) => {
                            // Drop a rejected allocation outside SharedSpace.
                            reservation = Ok(Some(slot));
                            capture_decline = "capture";
                        }
                    }
                }
                if mapped.is_some() || source.append(addr, len, &mut bytes).is_ok() {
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
        let (packed, buffer) = if let Some(mapped) = mapped {
            (Packed::Mapped(mapped), "mapped")
        } else {
            if bytes.len() != len {
                // Non-affine/untracked or a failed canonical copy retains
                // the original guest read under the same address-space loan.
                bytes.resize(len, 0);
                memory
                    .read(addr, &mut bytes)
                    .map_err(|detail| BootFault::Memory { detail })?;
            }
            (Packed::Ram(bytes), "ram")
        };
        let seed = Arc::new(CpuSeed {
            key,
            stamp,
            state: Mutex::new(SeedState::Packed(packed)),
        });
        platform::frame_trace::event(
            "nvn_image_seed_capture",
            format_args!(
                "seed={:p} route={route} bytes={size} buffer={buffer} decline={capture_decline}",
                Arc::as_ptr(&seed)
            ),
        );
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
        drop(memory);
        drop(reservation);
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
