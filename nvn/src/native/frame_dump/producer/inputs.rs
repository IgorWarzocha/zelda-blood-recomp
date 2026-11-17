//! Bound view planes, not guesses about the executed descriptor or LOD/layer.
use super::super::input::{self, PLANE_LIMIT, RAW_BUDGET};
use super::*;
use crate::native::provenance::NativePipeline;

pub(super) type PlaneKey = (u64, Option<u64>, u32, u32);

impl CaptureProducer {
    pub(super) fn select_inputs(
        &mut self,
        draw: &NativePipeline,
        parent_image: u64,
        seen: &mut HashSet<PlaneKey>,
        raw_bytes: &mut u64,
        policy: input::InputPolicy,
    ) {
        let mut images: HashSet<_> = self
            .inputs
            .iter()
            .map(|i| (i.identity.image, i.identity.write_generation))
            .collect();
        let mut plane_attempts = 0;
        let image_limit = policy.image_limit();
        for binding in &draw.images {
            let Some(texture) = &binding.texture else {
                continue;
            };
            if binding.descriptor_kind != Some(2) {
                continue;
            }
            let image_key = (texture.image, texture.write_generation);
            let omission = if texture.write_generation.is_none() {
                Some("IMMUTABLE_IMAGE_GENERATION_UNAVAILABLE")
            } else if texture.image == parent_image
                || draw
                    .outputs
                    .iter()
                    .any(|&(_, image)| image == texture.image)
            {
                Some("OUTPUT_ALIAS_NOT_CAPTURED_AS_SAMPLED_INPUT")
            } else if images.len() >= image_limit && !images.contains(&image_key) {
                Some("IMAGE_GENERATION_LIMIT")
            } else {
                None
            };
            if let Some(reason) = omission {
                let _ = writeln!(
                    self.text,
                    "input_omitted binding={} element={} view={:?} image={} reason={reason} max_image_generations={image_limit}",
                    binding.binding, binding.element, binding.view, texture.image
                );
                continue;
            }
            let view = match input::sampled_view(texture, policy) {
                Ok(view) => view,
                Err(reason) => {
                    let _ = writeln!(
                        self.text,
                        "input_omitted binding={} element={} identity={texture:#x?} reason={reason:?}",
                        binding.binding, binding.element
                    );
                    continue;
                }
            };
            let mut considered = 0u64;
            for plane in view.planes().take(PLANE_LIMIT) {
                if self.inputs.len() == PLANE_LIMIT || plane_attempts == PLANE_LIMIT {
                    break;
                }
                plane_attempts += 1;
                considered += 1;
                let plane = match plane {
                    Ok(plane) => plane,
                    Err(error) => {
                        let _ = writeln!(
                            self.text,
                            "input_plane_omitted image={} reason={error:?}",
                            texture.image
                        );
                        continue;
                    }
                };
                let key = (
                    texture.image,
                    texture.write_generation,
                    plane.level,
                    plane.layer,
                );
                if seen.contains(&key) {
                    let _ = writeln!(
                        self.text,
                        "input_plane_shared binding={} element={} view={:?} native_plane={key:?} metadata=bound_view_not_executed_selection",
                        binding.binding, binding.element, binding.view
                    );
                    continue;
                }
                if plane.bytes > RAW_BUDGET.saturating_sub(*raw_bytes) {
                    let _ = writeln!(
                        self.text,
                        "input_plane_omitted binding={} element={} native_plane={key:?} reason=SHARED_RAW_BUDGET bytes={} already_selected_bytes={raw_bytes} budget={RAW_BUDGET}",
                        binding.binding, binding.element, plane.bytes
                    );
                    continue;
                }
                seen.insert(key);
                images.insert(image_key);
                *raw_bytes += plane.bytes;
                self.inputs.push(CaptureInput {
                    identity: texture.clone(),
                    pipeline: draw.pipeline,
                    binding: binding.binding,
                    element: binding.element,
                    view: binding.view,
                    plane,
                    bytes: None,
                });
            }
            if considered < view.count() {
                let _ = writeln!(
                    self.text,
                    "input_view_incomplete binding={} element={} view={:?} total_planes={} considered_prefix_planes={considered} omitted_tail_planes={} reason=PLANE_LIMIT_256 order=absolute_mip_then_absolute_layer plane_count_unit=complete_native_subresource executed_subresource_unknown=true",
                    binding.binding,
                    binding.element,
                    binding.view,
                    view.count(),
                    view.count() - considered
                );
            }
        }
        let _ = writeln!(
            self.text,
            "input_selection sampled_policy={policy:?} image_generations={} planes={} raw_bytes={raw_bytes} max_image_generations={image_limit} max_planes={PLANE_LIMIT} plane_count_unit=complete_native_subresource max_considered_planes_per_selection={PLANE_LIMIT} shared_raw_budget={RAW_BUDGET} omitted_binding_metadata={} executed_descriptor_lod_layer_unknown=true",
            images.len(),
            self.inputs.len(),
            draw.omitted_images
        );
    }
}
