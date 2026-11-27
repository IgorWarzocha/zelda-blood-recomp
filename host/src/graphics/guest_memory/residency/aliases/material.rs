//! Resolve original immutable texture effects once per live storage mapping.
use super::rows::Effect;
use super::*;
use std::collections::HashSet;
use std::mem::size_of;

const EFFECT_METADATA_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct EffectRows {
    pub effect: Arc<Effect>,
    pub mapping: MappingProof,
    pub mapped: bool,
    pub missing: bool,
    pub missing_writer: bool,
}

#[derive(Clone)]
pub(super) struct MaterialRows {
    pub effects: Arc<[Arc<Effect>]>,
    pub mapping: MappingProof,
    pub missing: bool,
    pub missing_writer: bool,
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
    entries: HashMap<usize, MaterialLoan>,
    effects: Effects,
    installed: u64,
    lent: u64,
    mapping_lends: u64,
    requests: u64,
    composed_rows: u64,
}

struct Resolved {
    source: Weak<nvn::TextureEffects>,
    product: EffectRows,
    map: Option<u64>,
    missing_at: Option<u64>,
    checked_owner: u64,
    charge: usize,
}

#[derive(Default)]
struct Effects {
    entries: HashMap<(usize, bool), Resolved>,
    bytes: usize,
    requests: u64,
    lends: u64,
    mapping_lends: u64,
    builds: u64,
    built_rows: u64,
    lent_rows: u64,
    unretained: u64,
}

impl Effects {
    fn prune(&mut self) {
        let mut reclaimed = 0;
        self.entries.retain(|_, known| {
            let live = known.source.strong_count() != 0;
            if !live {
                reclaimed += known.charge;
            }
            live
        });
        self.bytes -= reclaimed;
    }
}

impl MaterialPlans {
    fn report(&self) {
        if self.requests % 256 != 0 {
            return;
        }
        let e = &self.effects;
        platform::frame_trace::event(
            "nvn_alias_geometry",
            format_args!(
                "material_requests={} material_builds={} material_lends={} material_rows_composed={} effect_requests={} effect_builds={} effect_lends={} effect_rows_built={} effect_rows_lent={} effect_live_bytes={} effect_unretained={} material_storage_lends={} effect_storage_lends={}",
                self.requests,
                self.installed,
                self.lent,
                self.composed_rows,
                e.requests,
                e.builds,
                e.lends,
                e.built_rows,
                e.lent_rows,
                e.bytes,
                e.unretained,
                self.mapping_lends,
                e.mapping_lends,
            ),
        );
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
        self.materials.entries.retain(|_, known| {
            !known
                .product
                .effects
                .iter()
                .any(|effect| effect.touches(surfaces))
        });
        let effects = &mut self.materials.effects;
        let mut reclaimed = 0;
        effects.entries.retain(|_, known| {
            if known.product.effect.touches(surfaces) {
                reclaimed += known.charge;
                false
            } else {
                true
            }
        });
        effects.bytes -= reclaimed;
        // Empty sparse coverage still has a storage receipt to revoke.
        self.installs = self.installs.wrapping_add(1);
        self.published_epoch.store(self.installs, Ordering::Release);
    }

    pub(super) fn material(
        &mut self,
        pools: &Pools,
        source: &nvn::DescriptorMaterial,
    ) -> Result<MaterialRows, BootFault> {
        self.materials.report();
        self.materials.requests += 1;
        let id = source.identity();
        let probe = source.ordered_count() == 0 && source.ordered_probe_join();
        if let Some(known) = self.materials.entries.get_mut(&id)
            && known.map.is_none_or(|r| {
                r == pools.descriptor_map_revision() || known.product.mapping.current()
            })
            && known.missing_at.is_none_or(|n| n == self.installs)
            && (known.checked_owner == self.installs || known.product.mapping.current())
        {
            self.materials.mapping_lends += u64::from(
                known.checked_owner != self.installs
                    || known
                        .map
                        .is_some_and(|r| r != pools.descriptor_map_revision()),
            );
            known.checked_owner = self.installs;
            known.map = known.map.map(|_| pools.descriptor_map_revision());
            self.materials.lent += 1;
            if probe {
                platform::frame_trace::event(
                    "nvn_ordered_material_owners",
                    format_args!("edge=alias resolved={id} route=registry-lend"),
                );
            }
            return Ok(known.product.clone());
        }
        if self.materials.installed.is_multiple_of(128) {
            self.materials
                .entries
                .retain(|_, known| known.source.strong_count() != 0);
        }
        // Source plans and issue prefixes can change while the material stays
        // immutable. Lend its original effect array across those boundaries.
        let mut effects = Vec::new();
        let mut mappings = Vec::new();
        let mut composed_rows = 0;
        let mut mapped = false;
        let mut missing = false;
        let mut missing_writer = false;
        for source_effect in source.texture_effects() {
            let product = self.effect_rows(pools, source_effect, source.ordered_count() != 0)?;
            mappings.push(product.mapping);
            mapped |= product.mapped;
            missing |= product.missing;
            missing_writer |= product.missing_writer;
            composed_rows += product.effect.len() as u64;
            if product.effect.len() != 0 {
                effects.push(product.effect);
            }
        }
        let product = MaterialRows {
            effects: rows::material(effects),
            mapping: MappingProof::join(mappings),
            missing,
            missing_writer,
        };
        self.materials.installed += 1;
        self.materials.composed_rows += composed_rows;
        if probe {
            platform::frame_trace::event(
                "nvn_ordered_material_owners",
                format_args!("edge=alias resolved={id} route=registry-build rows={composed_rows}"),
            );
        }
        self.materials.entries.insert(
            id,
            MaterialLoan {
                source: source.lifetime_key().1,
                product: product.clone(),
                map: mapped.then(|| pools.descriptor_map_revision()),
                missing_at: missing.then_some(self.installs),
                checked_owner: self.installs,
            },
        );
        Ok(product)
    }

    pub(super) fn effect_rows(
        &mut self,
        pools: &Pools,
        source: &Arc<nvn::TextureEffects>,
        writers_only: bool,
    ) -> Result<EffectRows, BootFault> {
        // The Weak keeps the original allocation identity unrecyclable without
        // keeping the view or its descriptor eligibility alive.
        let key = (Arc::as_ptr(source) as usize, writers_only);
        self.materials.effects.requests += 1;
        if let Some(known) = self.materials.effects.entries.get_mut(&key)
            && known.map.is_none_or(|r| {
                r == pools.descriptor_map_revision() || known.product.mapping.current()
            })
            && known.missing_at.is_none_or(|n| n == self.installs)
            && (known.checked_owner == self.installs || known.product.mapping.current())
        {
            self.materials.effects.mapping_lends += u64::from(
                known.checked_owner != self.installs
                    || known
                        .map
                        .is_some_and(|r| r != pools.descriptor_map_revision()),
            );
            known.checked_owner = self.installs;
            known.map = known.map.map(|_| pools.descriptor_map_revision());
            let product = known.product.clone();
            self.materials.effects.lends += 1;
            self.materials.effects.lent_rows += product.effect.len() as u64;
            return Ok(product);
        }
        if let Some(old) = self.materials.effects.entries.remove(&key) {
            self.materials.effects.bytes -= old.charge;
        }
        if self.materials.effects.builds.is_multiple_of(128) {
            self.materials.effects.prune();
        }
        let mut accesses = Vec::new();
        let mut mappings = Vec::new();
        let mut mapped = false;
        let mut missing = false;
        let mut missing_writer = false;
        for access in source
            .accesses()
            .iter()
            .filter(|a| !writers_only || a.write)
        {
            match self.collect_existing(pools, access, &mut accesses)? {
                Some((virtual_owner, mapping)) => {
                    mapped |= virtual_owner;
                    mappings.push(mapping);
                }
                None => {
                    missing = true;
                    missing_writer |= access.write;
                }
            }
        }
        let mapping = MappingProof::join(mappings);
        let effect = Arc::new(Effect::new(accesses));
        let charge = size_of::<((usize, bool), Resolved)>()
            + 3 * size_of::<usize>()
            + effect.bytes()
            + mapping.composition_bytes();
        let product = EffectRows {
            effect,
            mapping,
            mapped,
            missing,
            missing_writer,
        };
        let effects = &mut self.materials.effects;
        effects.builds += 1;
        effects.built_rows += product.effect.len() as u64;
        if charge <= EFFECT_METADATA_LIMIT.saturating_sub(effects.bytes) {
            effects.bytes += charge;
            effects.entries.insert(
                key,
                Resolved {
                    source: Arc::downgrade(source),
                    product: product.clone(),
                    map: mapped.then(|| pools.descriptor_map_revision()),
                    missing_at: missing.then_some(self.installs),
                    checked_owner: self.installs,
                    charge,
                },
            );
        } else {
            // Metadata pressure cannot refuse a current admitted operation.
            effects.unretained += 1;
        }
        Ok(product)
    }
}
