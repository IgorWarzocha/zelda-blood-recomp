//! Insertion-ordered alias ownership with indexed residency protection.
use super::Executor;
use super::textures::source_geometry::PreflightGeometry;
use std::collections::{HashMap, HashSet};
mod continuation;

#[derive(Default)]
pub(super) struct OperationTextures {
    order: Vec<u64>,
    members: HashSet<u64>,
    prepared_views: HashSet<u64>,
    aliases: HashMap<u64, u64>,
    pub(super) source_geometry: HashMap<u64, PreflightGeometry>,
    continuations: continuation::Continuations,
}

impl OperationTextures {
    pub(super) fn contains(&self, serial: &u64) -> bool {
        self.members.contains(serial)
    }

    pub(super) fn snapshot(&self) -> Vec<u64> {
        self.order.clone()
    }

    pub(super) fn view_prepared(&self, serial: u64) -> bool {
        self.prepared_views.contains(&serial)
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
        self.operation_textures.prepared_views.insert(serial);
    }

    pub(super) fn protect_texture(&mut self, serial: u64) {
        if let Some(command) = self.command_cursor {
            self.operation_textures.continuations.pin(command, serial);
            self.texture_cache.inactive.pin(serial);
        }
        if self.operation_textures.members.insert(serial) {
            self.operation_textures.order.push(serial);
            self.texture_cache.inactive.protect(serial);
        }
    }

    pub(super) fn clear_operation_textures(&mut self) {
        self.operation_textures.members.clear();
        self.operation_textures.prepared_views.clear();
        self.operation_textures.aliases.clear();
        self.operation_textures.source_geometry.clear();
        for serial in self.operation_textures.order.drain(..) {
            if let Some(texture) = self.textures.get(&serial) {
                self.texture_cache.inactive.restore(
                    serial,
                    texture.used_at,
                    texture.allocation_bytes,
                );
            }
        }
    }

    pub(super) fn touch_texture(&mut self, serial: u64, used_at: u64) {
        let inactive = !self.operation_textures.contains(&serial);
        let texture = self.textures.get_mut(&serial).unwrap();
        texture.used_at = used_at;
        self.texture_cache
            .inactive
            .touch(serial, used_at, texture.allocation_bytes, inactive);
    }
}
