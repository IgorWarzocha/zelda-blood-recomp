//! Original captured sampler rows retain their decoded numeric variants.
//! Capability obligations do not replace raw state or current slot admission.
use super::*;
use nvn::abi as vk;
use std::sync::OnceLock;

pub(in crate::graphics::guest_shaders) struct Decoded {
    pub info: vk::SamplerCreateInfo<'static>,
    pub options: nvn::SamplerOptions,
    pub views: nvn::SamplerViewRequirements,
}

pub(in crate::graphics::guest_shaders) struct SamplerEntry {
    parameters: [u8; 44],
    decoded: [OnceLock<Decoded>; 2],
}

impl SamplerEntry {
    fn new(parameters: [u8; 44]) -> Self {
        Self {
            parameters,
            decoded: Default::default(),
        }
    }

    pub fn native(&self, integer: bool) -> Result<&Decoded, BootFault> {
        let cell = &self.decoded[usize::from(integer)];
        if cell.get().is_none() {
            let (info, options) =
                crate::graphics::guest_shaders::sampler::native(&self.parameters, integer)?;
            let views = nvn::SamplerViewRequirements::new(options, info.border_color);
            // Only success is retained. A failed selected row keeps its original
            // validation position and cannot qualify another captured sampler.
            let _ = cell.set(Decoded {
                info,
                options,
                views,
            });
        }
        Ok(cell.get().unwrap())
    }
}

pub(in crate::graphics::guest_shaders) struct SamplerRows {
    pub entries: BTreeMap<u32, SamplerEntry>,
    pub modes: Vec<[u8; 3]>,
    pub pool_base: u32,
    pub pool_count: u32,
    pub(super) packed: Option<Arc<PackedRows>>,
    pub native: [OnceLock<nvn::SamplerArray>; 3],
    uses_required: bool,
    uses: [OnceLock<nvn::SamplerViewRequirements>; 2],
}

impl SamplerRows {
    pub fn modes(id: u32, params: &[u8; 44]) -> Result<[u8; 3], BootFault> {
        let mode = [params[2], params[3], params[4]];
        if mode.iter().any(|&word| word > 7) {
            return Err(fault(format!(
                "invalid NVN sampler {id} wrap modes {mode:?}"
            )));
        }
        Ok(mode)
    }

    fn new(
        entries: BTreeMap<u32, [u8; 44]>,
        modes: Vec<[u8; 3]>,
        packed: Option<Arc<PackedRows>>,
        pool_base: u32,
        pool_count: u32,
    ) -> Self {
        let uses_required = entries.values().any(|p| {
            p[7] != 0
                || (p[2..5].iter().any(|m| matches!(m, 0 | 2 | 4 | 5))
                    && p[24..40].iter().any(|&b| b != 0))
        });
        Self {
            entries: entries
                .into_iter()
                .map(|(id, p)| (id, SamplerEntry::new(p)))
                .collect(),
            modes,
            pool_base,
            pool_count,
            packed,
            native: Default::default(),
            uses_required,
            uses: Default::default(),
        }
    }

    pub fn direct(
        entries: BTreeMap<u32, [u8; 44]>,
        modes: Vec<[u8; 3]>,
        pool_base: u32,
        pool_count: u32,
    ) -> Self {
        Self::new(entries, modes, None, pool_base, pool_count)
    }

    pub fn retained(
        entries: BTreeMap<u32, [u8; 44]>,
        pool_base: u32,
        pool_count: u32,
    ) -> Result<Self, BootFault> {
        let modes = entries
            .iter()
            .map(|(&id, params)| Self::modes(id, params))
            .collect::<Result<Vec<_>, _>>()?;
        let packed = PackedRows::samplers(entries.keys().copied(), &modes);
        Ok(Self::new(
            entries,
            modes,
            Some(packed),
            pool_base,
            pool_count,
        ))
    }

    pub fn uses_required(&self) -> bool {
        self.uses_required
    }

    /// Opaque handles already admit every row in this exact captured directory.
    /// Fold each numeric variant once, in original sampler ordinal order.
    pub fn all_uses(&self, integer: bool) -> Result<nvn::SamplerViewRequirements, BootFault> {
        let cell = &self.uses[usize::from(integer)];
        if let Some(uses) = cell.get() {
            return Ok(*uses);
        }
        let mut uses = nvn::SamplerViewRequirements::default();
        for entry in self.entries.values() {
            uses = uses.union(entry.native(integer)?.views);
        }
        let _ = cell.set(uses);
        Ok(*cell.get().unwrap())
    }

    pub(in crate::graphics::guest_shaders::descriptors) fn block(
        &self,
        binding: u32,
    ) -> super::super::directory_map::Block {
        use super::super::directory_map::Block;
        let encode = || {
            let mut words = Vec::with_capacity(self.entries.len() * 16);
            for (i, (&guest_handle, &modes)) in self.entries.keys().zip(&self.modes).enumerate() {
                let entry = n::ImageMapEntry {
                    guest_handle,
                    binding,
                    element: i as u32,
                    sampler_policy: n::SamplerBinding::encode_policy(modes),
                };
                words.extend(entry.words().into_iter().flat_map(u32::to_le_bytes));
            }
            words
        };
        match &self.packed {
            Some(packed) => Block::Wide {
                rows: packed.clone(),
                binding,
            },
            None => Block::Inline {
                bytes: encode(),
                sampler: true,
            },
        }
    }
}
