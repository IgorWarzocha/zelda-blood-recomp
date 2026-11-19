//! The exact input recipe avoids identifying unchanged arrays a second time.
use super::{Bound, Plan};
use crate::{
    Error,
    gpu::game::{
        GameRenderer,
        graphics::descriptors::{ResolvedDescriptors, recipe::Prepared},
    },
};
use ash::vk;

impl GameRenderer {
    pub(in crate::gpu::game::graphics) fn heap_recipe_descriptors(
        &self,
        pipeline: u64,
        plan: &Plan,
        resolve: impl FnOnce() -> ResolvedDescriptors,
        recipe: Option<&Prepared>,
        feedback: &[u64],
        views: &[vk::ImageView],
    ) -> Result<Bound, Error> {
        if let Some(bound) = recipe.and_then(|recipe| recipe.heap(feedback)) {
            bound.capture(pipeline, self.logical.pipeline_capture.as_ref())?;
            return Ok(bound);
        }
        // Only a cold/changed layout needs a private descriptor-info array.
        let mut resolved = resolve();
        resolved.feedback_layout(views);
        let bound = self.heap_descriptors(pipeline, plan, resolved)?;
        if let Some(recipe) = recipe {
            recipe.remember_heap(feedback, &bound);
        }
        Ok(bound)
    }
}
