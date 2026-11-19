//! Insertion-ordered alias ownership with indexed residency protection.
use super::Executor;
use super::textures::{SourceReceipt, source_geometry::PreflightGeometry};
use crate::native::fast_map::FastMap;
use std::sync::Arc;
mod continuation;

#[derive(Default)]
pub(super) struct OperationTextures {
    order: Vec<u64>,
    members: FastMap<u64, ()>,
    prepared_views: FastMap<u64, ()>,
    aliases: FastMap<u64, u64>,
    pub(super) source_geometry: FastMap<u64, PreflightGeometry>,
    pub(super) deferred_images: super::native_shader::images::DeferredSources,
    pub(super) retained_preflight: FastMap<usize, Vec<u64>>,
    pub(super) retained_sampled_sources: FastMap<u64, Arc<SourceReceipt>>,
    continuations: continuation::Continuations,
}

impl OperationTextures {
    pub(super) fn contains(&self, serial: &u64) -> bool {
        self.members.contains_key(serial)
    }

    pub(super) fn snapshot(&self) -> Vec<u64> {
        self.order.clone()
    }

    pub(super) fn view_prepared(&self, serial: u64) -> bool {
        self.prepared_views.contains_key(&serial)
    }

    pub(super) fn residency_pinned(&self, serial: u64) -> bool {
        self.continuations.contains(serial)
    }

    pub(super) fn owner(&self, serial: u64) -> u64 {
        self.aliases.get(&serial).copied().unwrap_or(serial)
    }

    pub(super) fn share(&mut self, serial: u64, owner: u64) {
        if self.aliases.insert(serial, owner).is_none() {
            static SHARED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let count = SHARED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if count.is_power_of_two() {
                eprintln!(
                    "nvn: exact command image aliases shared={count}; one owner retains physical and canonical generations"
                );
            }
        }
    }
}

impl<'a> IntoIterator for &'a OperationTextures {
    type Item = &'a u64;
    type IntoIter = std::slice::Iter<'a, u64>;
    fn into_iter(self) -> Self::IntoIter {
        self.order.iter()
    }
}

impl Executor {
    pub(super) fn finish_texture_command(&mut self, command: (u64, u64, usize)) {
        let released = self.operation_textures.continuations.finish(command);
        for serial in released {
            if !self.scene.protects(serial) && !self.image_consumers.visibility_pinned(serial) {
                self.texture_cache.inactive.unpin(serial);
            }
        }
    }

    pub(super) fn abort_texture_commands(&mut self) {
        let released = self.operation_textures.continuations.clear();
        for serial in released {
            if !self.scene.protects(serial) && !self.image_consumers.visibility_pinned(serial) {
                self.texture_cache.inactive.unpin(serial);
            }
        }
    }

    pub(super) fn transfer_texture_residency(&mut self, owner: u64, target: u64) {
        self.scene.transfer(owner, target, &self.texture_owners);
        self.operation_textures
            .continuations
            .transfer(owner, target);
        if !self.image_consumers.visibility_pinned(owner) {
            self.texture_cache.inactive.unpin(owner);
        }
        if self.operation_textures.continuations.contains(target)
            || self.scene.protects(target)
            || self.image_consumers.visibility_pinned(target)
        {
            self.texture_cache.inactive.pin(target);
        }
    }

    pub(super) fn protect_texture_view(&mut self, serial: u64) {
        self.protect_texture(serial);
        self.operation_textures.prepared_views.insert(serial, ());
    }

    pub(super) fn protect_texture(&mut self, serial: u64) {
        if self.operation_textures.members.insert(serial, ()).is_none() {
            self.operation_textures.order.push(serial);
            if let Some(command) = self.command_cursor
                && self.operation_textures.continuations.pin(command, serial)
            {
                self.texture_cache.inactive.pin(serial);
            }
        }
    }

    pub(super) fn clear_operation_textures(&mut self) {
        self.operation_textures.deferred_images.clear();
        self.operation_textures.members.clear();
        self.operation_textures.prepared_views.clear();
        self.operation_textures.aliases.clear();
        self.operation_textures.source_geometry.clear();
        self.operation_textures.retained_preflight.clear();
        self.operation_textures.retained_sampled_sources.clear();
        self.operation_textures.order.clear();
        self.texture_cache.inactive.rebalance(|_| false);
    }
}
