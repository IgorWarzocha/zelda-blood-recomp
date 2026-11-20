//! Resolve each bound material's immutable regions once per live mapping.
//! Only geometry is reusable; ordered alias authority is decided at submission.
use super::*;

struct Resolved {
    _source: Weak<[nvn::TextureAccess]>,
    accesses: Weak<[Access]>,
    map: Option<u64>,
    missing_at: Option<u64>,
}

#[derive(Default)]
pub(in crate::graphics::guest_memory::residency) struct MaterialPlans {
    entries: HashMap<usize, Resolved>,
    installed: u64,
    lent: u64,
    saved_rows: u64,
}

impl Entries {
    fn material(
        &mut self,
        pools: &Pools,
        source: &Arc<[nvn::TextureAccess]>,
    ) -> Result<(Arc<[Access]>, bool), BootFault> {
        let id = source.as_ptr() as usize;
        if let Some(known) = self.materials.entries.get(&id)
            && known
                .map
                .is_none_or(|r| r == pools.descriptor_map_revision())
            && known.missing_at.is_none_or(|n| n == self.installs)
            && let Some(rows) = known.accesses.upgrade()
        {
            self.materials.lent += 1;
            self.materials.saved_rows += rows.len() as u64;
            if self.materials.lent.is_power_of_two() {
                eprintln!(
                    "nvn: material alias plans lent={} prepared={} geometry_rows_reused={}",
                    self.materials.lent, self.materials.installed, self.materials.saved_rows
                );
            }
            return Ok((rows, known.map.is_some()));
        }
        let mut rows = Vec::new();
        let mut mapped = false;
        let mut missing = false;
        for access in source.iter() {
            missing |= !self.owners.contains_key(&access.surface.identity());
            mapped |= self.collect_use(pools, access, &mut rows)?;
        }
        let rows: Arc<[_]> = rows.into();
        self.materials.installed += 1;
        if self.materials.installed % 128 == 0 {
            self.materials
                .entries
                .retain(|_, e| e.accesses.strong_count() != 0 && e._source.strong_count() != 0);
        }
        self.materials.entries.insert(
            id,
            Resolved {
                _source: Arc::downgrade(source),
                accesses: Arc::downgrade(&rows),
                map: mapped.then(|| pools.descriptor_map_revision()),
                missing_at: missing.then_some(self.installs),
            },
        );
        Ok((rows, mapped))
    }
}

impl Registry {
    pub(in crate::graphics::guest_memory) fn alias_points(
        &self,
        pools: &Pools,
        program: &nvn::Program,
    ) -> Result<(Vec<AliasPoint>, bool), BootFault> {
        let mut rows = Vec::new();
        let mut virtual_owner = false;
        let mut entries = self.0.lock().map_err(fault)?;
        for point in program.access_points() {
            let raw: Vec<_> = point
                .physical
                .iter()
                .copied()
                .filter(|access| pools.guest_physical(access.address..access.address + access.size))
                .collect();
            let mut images = Vec::new();
            for texture in &point.images {
                virtual_owner |= entries.collect_use(pools, texture, &mut images)?;
            }
            let material = if let Some(dir) = &point.material {
                let (rows, mapped) = entries.material(pools, dir)?;
                virtual_owner |= mapped;
                rows
            } else {
                Arc::default()
            };
            if !raw.is_empty() || !images.is_empty() || !material.is_empty() {
                rows.push(AliasPoint {
                    index: point.index,
                    raw,
                    images,
                    material,
                });
            }
        }
        Ok((rows, virtual_owner))
    }
}

impl Entries {
    pub(super) fn collect_use(
        &mut self,
        pools: &Pools,
        texture: &nvn::TextureAccess,
        images: &mut Vec<Access>,
    ) -> Result<bool, BootFault> {
        let Some(owner) = self.owners.get_mut(&texture.surface.identity()) else {
            return Ok(false);
        };
        let virtual_owner = owner.pool.is_virtual();
        for geometry in owner.alias_geometry(pools, texture.region)? {
            images.push(Access {
                image: Image {
                    surface: texture.surface.clone(),
                    geometry: geometry.clone(),
                },
                read: texture.read || (texture.write && !texture.overwrite),
                write: texture.write,
            });
        }
        Ok(virtual_owner)
    }
}
