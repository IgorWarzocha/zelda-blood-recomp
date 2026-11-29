//! SDK pool finalization retires logical storage only after earlier admitted
//! queue consumers cross their issue cut. Device submissions own actual use.
use super::pool::{Pool, Pools};
use super::*;
use crate::graphics::{guest_commands::PoolIssue, native_backend::publish_native_cpu_range};
use platform::fast_hash::FastHashMap;
use std::{
    cell::RefCell,
    ops::Range,
    sync::{Arc, MutexGuard},
};

pub(in crate::graphics) struct PoolUse<'a> {
    pool: &'a Pool,
    physical: Option<Range<u64>>,
    pools: &'a Pools,
    images: MutexGuard<'a, residency::Entries>,
    checked_images: RefCell<FastHashMap<u64, bool>>,
    checked_materials: RefCell<FastHashMap<usize, bool>>,
    closing_cuts: Option<usize>,
}

pub(super) struct Closing {
    pool: Arc<Pool>,
    cuts: usize,
}

impl PoolUse<'_> {
    pub fn serial(&self) -> u64 {
        self.pool.serial
    }

    pub fn closing_cuts(&self) -> Option<usize> {
        self.closing_cuts
    }

    pub fn logical(&self, address: u64, bytes: u64) -> bool {
        address < self.pool.address + self.pool.size
            && self.pool.address < address.saturating_add(bytes)
    }

    fn same_backing(&self, owner: &Arc<Pool>, address: u64, bytes: u64) -> bool {
        owner.serial == self.pool.serial
            || owner.is_virtual()
                && self
                    .pools
                    .device_backings(owner, address, bytes)
                    .iter()
                    .any(|span| span.pool.serial == self.pool.serial)
    }
}

impl nvn::ResourceQuery for PoolUse<'_> {
    fn surface(&self, image: &nvn::Surface) -> bool {
        let id = image.identity();
        *self
            .checked_images
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| {
                self.images
                    .owners
                    .get(&id)
                    .is_some_and(|o| self.same_backing(&o.pool, o.storage, o.layout.size))
            })
    }

    fn physical(&self, address: u64, bytes: u64) -> bool {
        self.physical
            .as_ref()
            .is_some_and(|range| address < range.end && range.start < address.saturating_add(bytes))
    }

    fn logical(&self, address: u64, bytes: u64) -> bool {
        self.logical(address, bytes)
    }

    fn storage(&self, image: nvn::ImageStorage) -> bool {
        image.pool == self.pool.serial
            || self
                .pools
                .find(image.address, image.bytes)
                .filter(|owner| owner.serial == image.pool)
                .is_some_and(|owner| self.same_backing(owner, image.address, image.bytes))
    }

    fn material(&self, material: &nvn::DescriptorMaterial) -> bool {
        *self
            .checked_materials
            .borrow_mut()
            .entry(material.identity())
            .or_insert_with(|| material.refers_to(self))
    }
}

impl Resources {
    /// Only an admitted metadata reader may retain this empty-set proof.
    pub(in crate::graphics) fn has_closing_pools(&self) -> bool {
        !self.pools.closing.is_empty()
    }

    /// Revoke caches at the original storage transition, not on every replay.
    /// The native owner indexes contain only weak plan links, never List owners.
    pub(super) fn retire_launch_plans(&mut self, pool: &Pool) -> Result<(), BootFault> {
        let (surfaces, affected) = {
            let mut query = self.pool_use(pool)?;
            let candidates = query
                .images
                .retirement_candidates(pool.serial, self.pools.backing_ranges(pool.serial));
            let nominated = candidates.len();
            let surfaces = candidates
                .into_iter()
                .filter_map(|id| query.images.owners.get(&id))
                .filter(|owner| query.same_backing(&owner.pool, owner.storage, owner.layout.size))
                .filter_map(|owner| owner.surface.upgrade())
                .collect::<Vec<_>>();
            eprintln!(
                "nvn.pool_retire_index kind=images pool={} candidates={nominated} registered={} live={}",
                pool.serial,
                query.images.owners.len(),
                surfaces.len(),
            );
            let affected = surfaces.iter().map(nvn::Surface::identity).collect();
            query.images.retire_alias_effects(&affected);
            (surfaces, affected)
        };
        self.coherence.retire_image_plans(&affected);
        pool.retire_launch_plans();
        for surface in surfaces {
            surface.retire_launch_plans();
        }
        Ok(())
    }

    fn pool_use<'a>(&'a self, pool: &'a Pool) -> Result<PoolUse<'a>, BootFault> {
        Ok(PoolUse {
            pool,
            physical: pool.physical_range(),
            pools: &self.pools,
            images: self.images.entries()?,
            checked_images: RefCell::default(),
            checked_materials: RefCell::default(),
            closing_cuts: None,
        })
    }

    pub(in crate::graphics) fn for_closing(
        &self,
        mut check: impl FnMut(&PoolUse<'_>) -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        for closing in self.pools.closing.values() {
            let mut use_ = self.pool_use(&closing.pool)?;
            use_.closing_cuts = Some(closing.cuts);
            check(&use_)?;
        }
        Ok(())
    }
}

pub(super) fn begin(guest: &mut GuestDevice, call: &mut Call<'_>) -> Result<bool, BootFault> {
    // The one existing continuation must finish the closed cut, then replay
    // finalization exactly once before mutating the SDK object.
    if !call.can_retry() {
        return Ok(false);
    }
    let Ok(pool) = guest.resources.pools.get(call.cpu.x[0]) else {
        return Ok(false);
    };
    if guest.resources.pools.closing.contains_key(&pool.serial) {
        return Err(fault(("concurrent NVN pool finalization", pool.serial)));
    }
    let issues: Vec<PoolIssue> = guest
        .commands
        .pool_retirement(&guest.resources.pool_use(&pool)?)?;
    if issues.is_empty() {
        return Ok(false);
    }
    let serial = pool.serial;
    let cuts = issues.len();
    guest.resources.pools.closing.insert(
        serial,
        Closing {
            pool: pool.clone(),
            cuts,
        },
    );
    platform::frame_trace::event(
        "nvn_pool_issue_retirement",
        format_args!("pool={serial} cuts={cuts}"),
    );
    if let Err(err) = call.defer_poll(
        move || {
            for issue in &issues {
                if !issue.ready()? {
                    return Ok(None);
                }
            }
            // Issue can arm CPU guards after finalize began. Publish just this
            // pool's guarded results before retry, never the whole queue tail.
            if let Some(base) = pool.source {
                publish_native_cpu_range(base, pool.size)?;
            }
            Ok(Some(None))
        },
        None,
        true,
    ) {
        guest.resources.pools.closing.remove(&serial);
        return Err(err);
    }
    Ok(true)
}
