//! A retained, device-independent vertex fetch declaration, separate from PSOs
//! and the live buffer owner for each binding.
use crate::{Error, GpuCaps, context::Context};
use ash::vk;

pub struct VertexInput {
    bindings: Box<[vk::VertexInputBindingDescription2EXT<'static>]>,
    attributes: Box<[vk::VertexInputAttributeDescription2EXT<'static>]>,
}

// These structs' pNext fields are null and never exposed to a mutating caller.
unsafe impl Send for VertexInput {}
unsafe impl Sync for VertexInput {}

impl VertexInput {
    pub fn new(
        caps: &GpuCaps,
        bindings: &[vk::VertexInputBindingDescription],
        attributes: &[vk::VertexInputAttributeDescription],
    ) -> Result<Self, Error> {
        let limits = &caps.limits;
        if !bindings.iter().enumerate().all(|(i, b)| {
            b.binding < limits.max_vertex_input_bindings
                && b.stride <= limits.max_vertex_input_binding_stride
                && bindings[..i].iter().all(|old| old.binding != b.binding)
                && matches!(
                    b.input_rate,
                    vk::VertexInputRate::VERTEX | vk::VertexInputRate::INSTANCE
                )
        }) || !attributes.iter().enumerate().all(|(i, a)| {
            a.location < limits.max_vertex_input_attributes
                && a.offset <= limits.max_vertex_input_attribute_offset
                && a.format != vk::Format::UNDEFINED
                && bindings.iter().any(|b| b.binding == a.binding)
                && attributes[..i].iter().all(|old| old.location != a.location)
        }) {
            return Err(Error::Invalid("invalid dynamic vertex input"));
        }
        Ok(Self {
            bindings: bindings
                .iter()
                .map(|b| {
                    vk::VertexInputBindingDescription2EXT::default()
                        .binding(b.binding)
                        .stride(b.stride)
                        .input_rate(b.input_rate)
                        .divisor(1)
                })
                .collect(),
            attributes: attributes
                .iter()
                .map(|a| {
                    vk::VertexInputAttributeDescription2EXT::default()
                        .location(a.location)
                        .binding(a.binding)
                        .format(a.format)
                        .offset(a.offset)
                })
                .collect(),
        })
    }

    pub(super) fn encode(&self, ctx: &Context, cmd: vk::CommandBuffer) {
        let input = ctx
            .renderer
            .vertex_input()
            .expect("enabled dynamic vertex input");
        unsafe { input.cmd_set_vertex_input(cmd, &self.bindings, &self.attributes) };
    }
}
