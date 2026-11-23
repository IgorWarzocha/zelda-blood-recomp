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
