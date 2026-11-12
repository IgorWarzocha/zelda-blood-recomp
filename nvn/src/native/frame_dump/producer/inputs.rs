//! Shared bounded sampled-input selection for the final writer and its ancestry.
use super::*;
use crate::native::provenance::NativePipeline;

impl CaptureProducer {
    pub(super) fn select_inputs(
        &mut self,
        draw: &NativePipeline,
        parent_image: u64,
        seen: &mut HashSet<(u64, Option<u64>)>,
        raw_bytes: &mut u64,
    ) {
        for binding in &draw.images {
            let Some(texture) = &binding.texture else {
                continue;
            };
            if binding.descriptor_kind != Some(2)
                || texture.image == parent_image
                || draw
                    .outputs
                    .iter()
                    .any(|&(_, image)| image == texture.image)
                || seen.contains(&(texture.image, texture.write_generation))
            {
                continue;
            }
            let size = match super::super::input::byte_size(texture) {
                Ok(size) => size,
                Err(reason) => {
                    let _ = writeln!(self.text,
                        "input_omitted parent_image={parent_image} binding={} identity={texture:#x?} reason={reason:?}", binding.binding);
                    continue;
                }
            };
            if size > super::super::input::RAW_BUDGET.saturating_sub(*raw_bytes) {
                let _ = writeln!(self.text,
                    "input_omitted parent_image={parent_image} binding={} image={} reason=SHARED_RAW_BUDGET bytes={size} already_selected_bytes={raw_bytes} budget={}",
                    binding.binding, texture.image, super::super::input::RAW_BUDGET);
                continue;
            }
            if self.inputs.len() == 8 {
                self.text
                    .push_str("chain_status=INCOMPLETE_INPUT_LIMIT_8\n");
                break;
            }
            seen.insert((texture.image, texture.write_generation));
            *raw_bytes += size;
            self.inputs.push(CaptureInput {
                identity: texture.clone(),
                pipeline: draw.pipeline,
                binding: binding.binding,
                bytes: None,
            });
        }
    }
}
