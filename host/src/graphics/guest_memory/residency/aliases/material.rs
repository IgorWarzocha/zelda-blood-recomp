//! Alias geometry follows original immutable effect owners, not material combinations.
use super::rows::{Effect, Rows, Segment};
use super::*;
use std::collections::HashSet;
use std::mem::{size_of, size_of_val};

const EFFECT_METADATA_LIMIT: usize = 16 * 1024 * 1024;

struct Resolved {
    source: Weak<dyn Send + Sync>,
    product: MaterialRows,
    map: Option<u64>,
    missing_at: Option<u64>,
    checked_owner: u64,
}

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
    pub accesses: Option<Arc<Rows>>,
    pub mapping: MappingProof,
    pub missing: bool,
    pub missing_writer: bool,
}

struct ResolvedEffect {
    source: Weak<nvn::TextureEffects>,
    product: EffectRows,
    map: Option<u64>,
    missing_at: Option<u64>,
    checked_owner: u64,
    charge: usize,
}

#[derive(Default)]
struct Effects {
    entries: HashMap<(usize, bool), ResolvedEffect>,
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

#[derive(Default)]
pub(in crate::graphics::guest_memory::residency) struct MaterialPlans {
    entries: HashMap<usize, Resolved>,
    effects: Effects,
    installed: u64,
    lent: u64,
    mapping_lends: u64,
    saved_rows: u64,
    requests: u64,
    composed_rows: u64,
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
                .accesses
                .as_ref()
                .is_some_and(|rows| rows.touches(surfaces))
        });
        let effects = &mut self.materials.effects;
        let mut reclaimed = 0;
        effects.entries.retain(|_, known| {
            if known
                .product
                .effect
                .segments
                .iter()
                .any(|segment| surfaces.contains(&segment.surface()))
            {
                reclaimed += known.charge;
                false
            } else {
                true
            }
        });
        effects.bytes -= reclaimed;
        // Sparse products can retain only a receipt, with no row to evict and
        // no mapped page to advance the map revision. Publish this owner change
        // under the same guard so their next loan reaches the retired-pool check.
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
            let product = known.product.clone();
            self.materials.lent += 1;
            self.materials.saved_rows += product.accesses.as_ref().map_or(0, |r| r.len() as u64);
            return Ok(product);
        }
        // Unchanged lookups borrow their products without rescanning every
        // other nomination. Housekeeping follows actual product admissions.
        if self.materials.installed.is_multiple_of(128) {
            self.materials
                .entries
                .retain(|_, known| known.source.strong_count() != 0);
            self.materials.effects.prune();
        }
        // Ordered sampled alternatives have no geometry authority yet. Only
        // their already-realised writer profile is admitted before selection.
        let writers_only = source.ordered_count() != 0;
        let mut products = Vec::new();
        let mut mappings = Vec::new();
        let mut mapped = false;
        let mut missing = false;
        let mut missing_writer = false;
        for effects in source.texture_effects() {
            let product = self.effect_rows(pools, effects, writers_only)?;
            mappings.push(product.mapping);
            mapped |= product.mapped;
            missing |= product.missing;
            missing_writer |= product.missing_writer;
            if product.effect.len() != 0 {
                products.push(product.effect);
            }
        }
        let rows = (!products.is_empty()).then(|| Arc::new(Rows::new(products)));
        self.materials.installed += 1;
        self.materials.composed_rows += rows.as_ref().map_or(0, |r| r.len() as u64);
        let product = MaterialRows {
            accesses: rows,
            mapping: MappingProof::join(mappings),
            missing,
            missing_writer,
        };
        self.materials.entries.insert(
            id,
            Resolved {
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
        // The Weak keeps this exact allocation identity unrecyclable without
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
        let rows = accesses.len();
        let segments = Segment::split(accesses);
        let charge = size_of::<((usize, bool), ResolvedEffect)>()
            + 3 * size_of::<usize>()
            + size_of_val(segments.as_ref())
            + segments.iter().map(|s| s.bytes()).sum::<usize>()
            + size_of::<Effect>()
            + mapping.composition_bytes()
            + 2 * size_of::<usize>();
        let product = EffectRows {
            effect: Arc::new(Effect::new(segments)),
            mapping,
            mapped,
            missing,
            missing_writer,
        };
        let effects = &mut self.materials.effects;
        effects.builds += 1;
        effects.built_rows += rows as u64;
        if charge <= EFFECT_METADATA_LIMIT.saturating_sub(effects.bytes) {
            effects.bytes += charge;
            effects.entries.insert(
                key,
                ResolvedEffect {
                    source: Arc::downgrade(source),
                    product: product.clone(),
                    map: mapped.then(|| pools.descriptor_map_revision()),
                    missing_at: missing.then_some(self.installs),
                    checked_owner: self.installs,
                    charge,
                },
            );
        } else {
            // Cache pressure cannot refuse an admitted current operation.
            effects.unretained += 1;
        }
        Ok(product)
    }
}
