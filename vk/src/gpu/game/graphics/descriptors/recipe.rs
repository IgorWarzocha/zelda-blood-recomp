//! Retain descriptor validity until a resource owner can revoke it.
mod metrics;
use super::super::{ImageBindings, heap, pipeline::Pipeline};
use super::*;
use crate::gpu::game::dependencies::{Accesses, ImageAccesses};
use std::sync::Mutex;

// NVN exposes at most eight color slots. Other packets still use the validator.
#[derive(Default, PartialEq, Eq)]
pub(in crate::gpu::game::graphics) struct AttachmentKey {
    pub colors: [Option<Identity>; 8],
    pub depth: Option<Identity>,
}

pub(in crate::gpu::game::graphics) struct Prepared {
    pipeline: Identity,
    resolved: ResolvedDescriptors,
    // Logical texture/texel views keep their backing registration in place.
    // The owner stamp covers view incarnations and monotonic initialization.
    // The actual draw still applies and retains every access.
    pub uses: Uses,
    images: ImageAccesses,
    disjoint_targets: Mutex<Option<AttachmentKey>>,
    heap: Mutex<Option<(Vec<u64>, heap::WeakBound)>>,
}

impl Prepared {
    pub(in crate::gpu::game::graphics) fn accesses(&self) -> Accesses<'_> {
        self.images.alongside(self.uses.accesses.clone())
    }

    pub(in crate::gpu::game::graphics) fn resolved(&self) -> ResolvedDescriptors {
        self.resolved.clone()
    }

    /// Only use after this recipe's live check. Both sides of the alias proof
    /// identify immutable view incarnations, not reusable registration IDs.
    pub(in crate::gpu::game::graphics) fn disjoint_from(&self, targets: &AttachmentKey) -> bool {
        let hit = self
            .disjoint_targets
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            == Some(targets);
        if hit {
            metrics::disjoint(self.resolved.images.len());
        }
        hit
    }

    pub(in crate::gpu::game::graphics) fn remember_disjoint(&self, targets: AttachmentKey) {
        *self
            .disjoint_targets
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(targets);
    }

    pub(in crate::gpu::game::graphics) fn heap(&self, feedback: &[u64]) -> Option<heap::Bound> {
        let saved = self.heap.lock().unwrap_or_else(|p| p.into_inner());
        let (layouts, weak) = saved.as_ref()?;
        // Current desired feedback layout, never the image's previous Vk layout.
        if layouts != feedback {
            return None;
        }
        let bound = weak.upgrade()?;
        metrics::heap(self.resolved.images.len());
        Some(bound)
    }

    pub(in crate::gpu::game::graphics) fn remember_heap(
        &self,
        feedback: &[u64],
        bound: &heap::Bound,
    ) {
        *self.heap.lock().unwrap_or_else(|p| p.into_inner()) =
            Some((feedback.to_vec(), bound.downgrade()));
    }

    fn live(&self, renderer: &GameRenderer) -> (bool, usize) {
        let mut visited = 0;
        for entry in self.resolved.images.iter() {
            visited += 1;
            if let Some(id) = entry.source.1 {
                if renderer.graphics.samplers.get(&id).map(|s| s.identity) != entry.sampler_identity
                {
                    return (false, visited);
                }
            }
            let kind = entry.slot.2;
            if kind == vk::DescriptorType::SAMPLER {
                continue;
            }
            let Some(id) = entry.source.0 else {
                continue;
            };
            if super::super::texel::is_texel(kind) {
                if renderer.graphics.texels.get(&id).map(|v| v.identity) != entry.view_identity {
                    return (false, visited);
                }
            } else {
                let Some(view) = renderer.graphics.views.get(&id) else {
                    return (false, visited);
                };
                if Some(view.identity) != entry.view_identity {
                    return (false, visited);
                }
                let Some(image) = renderer.graphics.images.get(&view.image) else {
                    return (false, visited);
                };
                if kind != vk::DescriptorType::STORAGE_IMAGE && !image.initialized(view) {
                    return (false, visited);
                }
            }
        }
        (true, visited)
    }
}

impl GameRenderer {
    pub(in crate::gpu::game::graphics) fn live_descriptor_recipe(
        &self,
        pipeline: &Pipeline,
        owner: Option<&ImageBindings>,
    ) -> Option<Arc<Prepared>> {
        let owner = owner?;
        let (liveness, prepared) = owner
            .prepared()
            .filter(|(_, p)| p.pipeline == pipeline.identity)?;
        let current = self.graphics.descriptor_liveness;
        if liveness == current {
            metrics::resolve(0, prepared.resolved.images.len());
            return Some(prepared);
        }
        // An unrelated removal only costs one exact recheck. Keep the same
        // resolved descriptors, uses and heap owner when all targets survived.
        let (live, visited) = prepared.live(self);
        metrics::resolve(
            visited,
            if live {
                prepared.resolved.images.len()
            } else {
                0
            },
        );
        if !live {
            // Missing/replaced resources use the ordinary validator and keep
            // its original failure and diagnostics.
            return None;
        }
        owner.retain(current, prepared.clone());
        Some(prepared)
    }
}

impl Prepared {
    pub(in crate::gpu::game::graphics) fn retain(
        owner: &ImageBindings,
        pipeline: &Pipeline,
        liveness: u64,
        resolved: ResolvedDescriptors,
        mut uses: Uses,
    ) -> Arc<Self> {
        let images = ImageAccesses::retain(&mut uses.accesses);
        let prepared = Arc::new(Self {
            pipeline: pipeline.identity,
            resolved,
            uses,
            images,
            disjoint_targets: Mutex::default(),
            heap: Mutex::default(),
        });
        owner.retain(liveness, prepared.clone());
        prepared
    }
}
