//! Resolve original immutable texture effects once per live storage mapping.
use super::rows::Effect;
use super::*;
use std::collections::HashSet;
use std::mem::size_of;

const EFFECT_METADATA_LIMIT: usize = 64 * 1024 * 1024;
const EFFECT_PRUNE_MIN_INTERVAL: u64 = 4096;

#[derive(Clone)]
pub(super) struct EffectRows {
    pub effect: Arc<Effect>,
    pub mapping: MappingProof,
    pub mapped: bool,
    pub missing: bool,
    pub missing_writer: bool,
    pub missing_surfaces: Arc<[u64]>,
}

#[derive(Clone)]
pub(super) struct MaterialRows {
    pub effects: Arc<[Arc<Effect>]>,
    pub mapping: MappingProof,
    pub missing: bool,
    pub missing_writer: bool,
    pub missing_surfaces: Arc<[u64]>,
}

struct MaterialLoan {
    source: Weak<dyn Send + Sync>,
    product: MaterialRows,
    map: Option<u64>,
    missing_at: Option<u64>,
    checked_owner: u64,
}

#[derive(Default)]
pub(in crate::graphics::guest_memory::residency) struct MaterialPlans {
    entries: platform::fast_hash::FastHashMap<usize, MaterialLoan>,
    effects: Effects,
    installed: u64,
}

struct Resolved {
    source: Weak<dyn Send + Sync>,
    product: EffectRows,
    map: Option<u64>,
    missing_at: Option<u64>,
    checked_owner: u64,
    charge: usize,
}

#[derive(Default)]
struct Effects {
    entries: platform::fast_hash::FastHashMap<(usize, bool), Resolved>,
    bytes: usize,
    builds: u64,
    last_prune_builds: u64,
}

impl Effects {
    fn maybe_prune(&mut self) {
        if self.builds.wrapping_sub(self.last_prune_builds) < EFFECT_PRUNE_MIN_INTERVAL {
            return;
        }
        self.last_prune_builds = self.builds;
        let mut reclaimed = 0;
        let dead: Vec<Resolved> = self
            .entries
            .extract_if(|_, known| {
                let expired = known.source.strong_count() == 0;
                if expired {
                    reclaimed += known.charge;
                }
                expired
            })
            .map(|(_, known)| known)
            .collect();
        self.bytes -= reclaimed;
        if !dead.is_empty() {
            crate::graphics::guest_commands::offload_drop(dead);
        }
    }
}

impl Entries {
    pub(in crate::graphics::guest_memory) fn retire_alias_effects(
        &mut self,
        surfaces: &HashSet<u64>,
    ) {
        if surfaces.is_empty() {
            return;
        }
        for id in surfaces {
            if let Some(owner) = self.owners.get(id) {
                owner.mapping.retire();
            }
        }
        let dead_materials: Vec<MaterialLoan> = self
            .materials
            .entries
            .extract_if(|_, known| {
                known
                    .product
                    .effects
                    .iter()
                    .any(|effect| effect.touches(surfaces))
            })
            .map(|(_, known)| known)
            .collect();
        let effects = &mut self.materials.effects;
        let mut reclaimed = 0;
        let dead_effects: Vec<Resolved> = effects
            .entries
            .extract_if(|_, known| {
                if known.product.effect.touches(surfaces) {
                    reclaimed += known.charge;
                    true
                } else {
                    false
                }
            })
            .map(|(_, known)| known)
            .collect();
        effects.bytes -= reclaimed;
        if !dead_materials.is_empty() || !dead_effects.is_empty() {
            crate::graphics::guest_commands::offload_drop((dead_materials, dead_effects));
        }
        // Empty sparse coverage still has a storage receipt to revoke.
        self.installs = self.installs.wrapping_add(1);
        self.recent_installs.record(self.installs, 0);
        self.published_epoch.store(self.installs, Ordering::Release);
    }

    pub(super) fn material(
        &mut self,
        pools: GeometryPools<'_>,
        source: &nvn::DescriptorMaterial,
    ) -> Result<MaterialRows, BootFault> {
        let id = source.identity();
        if let Some(known) = self.materials.entries.get_mut(&id)
            && known
                .map
                .is_none_or(|r| r == pools.revision || known.product.mapping.current())
            && (known.missing_at.is_none_or(|n| n == self.installs)
                || !known
                    .product
                    .missing_surfaces
                    .iter()
                    .any(|sid| self.owners.contains_key(sid)))
            && (known.checked_owner == self.installs || known.product.mapping.current())
        {
            known.checked_owner = self.installs;
            known.map = known.map.map(|_| pools.revision);
            if known.missing_at.is_some() {
                known.missing_at = Some(self.installs);
            }
            return Ok(known.product.clone());
        }
        if self.materials.installed.is_multiple_of(16384) && self.materials.entries.len() > 2048 {
            let dead: Vec<MaterialLoan> = self
                .materials
                .entries
                .extract_if(|_, known| known.source.strong_count() == 0)
                .map(|(_, known)| known)
                .collect();
            if !dead.is_empty() {
                crate::graphics::guest_commands::offload_drop(dead);
            }
        }
        // Source plans and issue prefixes can change while the material stays
        // immutable. Lend its original effect array across those boundaries.
        let mut effects = Vec::new();
        let mut mappings = Vec::new();
        let mut mapped = false;
        let mut missing = false;
        let mut missing_writer = false;
        let mut missing_surfaces = Vec::new();
        for source_effect in source.texture_effects() {
            let product =
                self.effect_rows(pools, source_effect.into(), source.ordered_count() != 0)?;
            mappings.push(product.mapping);
            mapped |= product.mapped;
            missing |= product.missing;
            missing_writer |= product.missing_writer;
            if !product.missing_surfaces.is_empty() {
                missing_surfaces.extend_from_slice(&product.missing_surfaces);
            }
            if product.effect.len() != 0 {
                effects.push(product.effect);
            }
        }
        missing_surfaces.sort_unstable();
        missing_surfaces.dedup();
        let product = MaterialRows {
            effects: rows::material(effects),
            mapping: MappingProof::join(mappings),
            missing,
            missing_writer,
            missing_surfaces: missing_surfaces.into(),
        };
        self.materials.installed += 1;
        self.materials.entries.insert(
            id,
            MaterialLoan {
                source: source.lifetime_key().1,
                product: product.clone(),
                map: mapped.then(|| pools.revision),
                missing_at: missing.then_some(self.installs),
                checked_owner: self.installs,
            },
        );
        Ok(product)
    }

    pub(super) fn effect_only(
        &mut self,
        pools: GeometryPools<'_>,
        source: nvn::TextureEffectRows<'_>,
        writers_only: bool,
    ) -> Result<Arc<Effect>, BootFault> {
        let key = (source.identity(), writers_only);
        if let Some(known) = self.materials.effects.entries.get_mut(&key)
            && known
                .map
                .is_none_or(|r| r == pools.revision || known.product.mapping.current())
            && (known.missing_at.is_none_or(|n| n == self.installs)
                || !known
                    .product
                    .missing_surfaces
                    .iter()
                    .any(|sid| self.owners.contains_key(sid)))
            && (known.checked_owner == self.installs || known.product.mapping.current())
        {
            known.checked_owner = self.installs;
            known.map = known.map.map(|_| pools.revision);
            if known.missing_at.is_some() {
                known.missing_at = Some(self.installs);
            }
            return Ok(known.product.effect.clone());
        }
        Ok(self.effect_rows(pools, source, writers_only)?.effect)
    }

    pub(super) fn effect_rows(
        &mut self,
        pools: GeometryPools<'_>,
        source: nvn::TextureEffectRows<'_>,
        writers_only: bool,
    ) -> Result<EffectRows, BootFault> {
        // The Weak keeps the original allocation identity unrecyclable without
        // keeping the view or its descriptor eligibility alive.
        let key = (source.identity(), writers_only);
        if let Some(known) = self.materials.effects.entries.get_mut(&key)
            && known
                .map
                .is_none_or(|r| r == pools.revision || known.product.mapping.current())
            && (known.missing_at.is_none_or(|n| n == self.installs)
                || !known
                    .product
                    .missing_surfaces
                    .iter()
                    .any(|sid| self.owners.contains_key(sid)))
            && (known.checked_owner == self.installs || known.product.mapping.current())
        {
            known.checked_owner = self.installs;
            known.map = known.map.map(|_| pools.revision);
            if known.missing_at.is_some() {
                known.missing_at = Some(self.installs);
            }
            return Ok(known.product.clone());
        }
        if let Some(old) = self.materials.effects.entries.remove(&key) {
            self.materials.effects.bytes -= old.charge;
        }
        if self.materials.effects.builds.is_multiple_of(16384)
            && self.materials.effects.bytes > EFFECT_METADATA_LIMIT / 2
        {
            self.materials.effects.maybe_prune();
        }
        let mut accesses = Vec::new();
        let mut cpu_inputs: Vec<rows::CpuInput> = Vec::new();
        let mut mappings = Vec::new();
        let mut mapped = false;
        let mut missing = false;
        let mut missing_writer = false;
        let mut missing_surfaces = Vec::new();
        for access in source.iter().filter(|a| !writers_only || a.write) {
            let first = accesses.len();
            match self.collect_existing(pools.index, access, &mut accesses)? {
                Some((virtual_owner, mapping)) => {
                    mapped |= virtual_owner;
                    mappings.push(mapping);
                    if let Some(read) = accesses.get(first).filter(|a| a.read)
                        && let Some(input) = &self.owners[&read.image.surface.identity()].linear
                        && !cpu_inputs.iter().any(|r| Arc::ptr_eq(&r.input, input))
                    {
                        let start = read.image.geometry.backing.address();
                        cpu_inputs.push(rows::CpuInput {
                            surface: read.image.surface.clone(),
                            input: input.clone(),
                            physical: start..start + read.image.geometry.backing.size(),
                        });
                    }
                }
                None => {
                    missing = true;
                    missing_writer |= access.write;
                    missing_surfaces.push(access.surface.identity());
                }
            }
        }
        missing_surfaces.sort_unstable();
        missing_surfaces.dedup();
        let mapping = MappingProof::join(mappings);
        let mut effect = Effect::new(accesses);
        effect.cpu_inputs = cpu_inputs.into_boxed_slice();
        let effect = Arc::new(effect);
        let charge = size_of::<((usize, bool), Resolved)>()
            + 3 * size_of::<usize>()
            + effect.bytes()
            + mapping.composition_bytes()
            + missing_surfaces.len() * size_of::<u64>();
        let product = EffectRows {
            effect,
            mapping,
            mapped,
            missing,
            missing_writer,
            missing_surfaces: missing_surfaces.into(),
        };
        let effects = &mut self.materials.effects;
        effects.builds += 1;
        if charge > EFFECT_METADATA_LIMIT.saturating_sub(effects.bytes) {
            effects.maybe_prune();
        }
        if charge <= EFFECT_METADATA_LIMIT.saturating_sub(effects.bytes) {
            effects.bytes += charge;
            effects.entries.insert(
                key,
                Resolved {
                    source: source.downgrade(),
                    product: product.clone(),
                    map: mapped.then(|| pools.revision),
                    missing_at: missing.then_some(self.installs),
                    checked_owner: self.installs,
                    charge,
                },
            );
        }
        Ok(product)
    }
}
