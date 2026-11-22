//! A singleton table belongs to its exact original view/sampler, not a material.
use super::*;
use native_vk::graphics::GraphicsHeapBindingArray;
impl HeapPlan {
    pub(super) fn singleton<'a>(
        &'a self,
        ctx: &Context,
        kind: vk::DescriptorType,
        descriptor: &'a Descriptor,
        encoded: &HeapDescriptor,
    ) -> Result<Option<&'a GraphicsHeapBindingArray>, Error> {
        let slot = match &descriptor.value {
            DescriptorValue::Texture(view) => {
                &view.0.heap_singletons[usize::from(kind == vk::DescriptorType::STORAGE_IMAGE)]
            }
            DescriptorValue::Sampler(sampler) => &sampler.0.heap_singleton,
            DescriptorValue::NullSampledImage => &self.null_array,
            _ => return Ok(None),
        };
        if slot.get().is_none() {
            let array = ctx
                .renderer
                .graphics_heap_singleton(encoded)
                .map_err(error)?;
            let _ = slot.set(array);
        }
        Ok(slot.get())
    }
}
pub(crate) fn visit_singletons(
    descriptors: &[Descriptor],
    visit: &mut dyn FnMut(usize, usize, usize) -> bool,
) {
    for descriptor in descriptors {
        match &descriptor.value {
            DescriptorValue::Texture(view) | DescriptorValue::OrderedSampled(view) => {
                for array in view.0.heap_singletons.iter().filter_map(OnceLock::get) {
                    array.visit_metadata(visit);
                }
            }
            DescriptorValue::Sampler(sampler) => {
                if let Some(array) = sampler.0.heap_singleton.get() {
                    array.visit_metadata(visit);
                }
            }
            _ => {}
        }
    }
}
