//! Reuse immutable declaration resolution; admit mutable resource state every draw.
mod metrics;
use super::super::{ImageBindings, heap, pipeline::Pipeline};
use super::*;
use std::sync::Mutex;

pub(in crate::gpu::game::graphics) struct Prepared {
    pipeline: Identity,
    resolved: ResolvedDescriptors,
    heap: Mutex<Option<(Vec<u64>, heap::WeakBound)>>,
}

pub(in crate::gpu::game::graphics) struct Selected {
    pub resolved: ResolvedDescriptors,
    pub recipe: Option<Arc<Prepared>>,
}

impl Prepared {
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
    pub(in crate::gpu::game::graphics) fn descriptor_recipe(
        &self,
        pipeline: &Pipeline,
        buffers: &[BufferBinding],
        images: &[ImageBinding],
        owner: Option<&ImageBindings>,
        limits: &vk::PhysicalDeviceLimits,
        validation: &mut Validation,
    ) -> Selected {
        // Native roots carry buffers separately. Other callers keep the owning
        // validators; an unrelated owner can never certify this packet's shape.
        let owner =
            owner.filter(|o| o.owns(images) && buffers.is_empty() && pipeline.heap.is_some());
        if let Some(prepared) = owner
            .and_then(ImageBindings::prepared)
            .filter(|p| p.pipeline == pipeline.identity)
        {
            let (live, visited) = prepared.live(self);
            metrics::resolve(
                visited,
                if live {
                    prepared.resolved.images.len()
                } else {
                    0
                },
            );
            if live {
                return Selected {
                    resolved: prepared.resolved.clone(),
                    recipe: Some(prepared),
                };
            }
            // Missing/replaced resources and changed initialization go through
            // the ordinary validators, preserving their errors and diagnostics.
        }
        let resolved = self.validate_descriptors(
            &pipeline.bindings,
            buffers,
            images,
            limits,
            pipeline.heap.is_some(),
            validation,
        );
        let recipe = owner.filter(|_| validation.result().is_ok()).map(|owner| {
            let prepared = Arc::new(Prepared {
                pipeline: pipeline.identity,
                resolved: resolved.clone(),
                heap: Mutex::default(),
            });
            owner.retain(prepared.clone());
            prepared
        });
        Selected { resolved, recipe }
    }
}
