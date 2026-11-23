//! A retained, device-independent vertex fetch declaration, separate from PSOs
//! and the live buffer owner for each binding.
use crate::{Error, GpuCaps, context::Context};
use ash::vk;

pub struct VertexInput {
    bindings: Box<[vk::VertexInputBindingDescription2EXT<'static>]>,
    attributes: Box<[vk::VertexInputAttributeDescription2EXT<'static>]>,
}

/// Scalar declaration copied into recorded command state. It owns no device
/// resources and can qualify an equal declaration from a different host owner.
pub(crate) struct VertexDeclaration {
    bindings: Box<[(u32, u32, vk::VertexInputRate, u32)]>,
    attributes: Box<[(u32, u32, vk::Format, u32)]>,
}

impl VertexDeclaration {
    pub(crate) fn matches(&self, input: &VertexInput) -> bool {
        self.bindings.iter().copied().eq(input
            .bindings
            .iter()
            .map(|b| (b.binding, b.stride, b.input_rate, b.divisor)))
            && self.attributes.iter().copied().eq(input
                .attributes
                .iter()
                .map(|a| (a.location, a.binding, a.format, a.offset)))
    }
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

    pub(crate) fn declaration(&self) -> VertexDeclaration {
        VertexDeclaration {
            bindings: self
                .bindings
                .iter()
                .map(|b| (b.binding, b.stride, b.input_rate, b.divisor))
                .collect(),
            attributes: self
                .attributes
                .iter()
                .map(|a| (a.location, a.binding, a.format, a.offset))
                .collect(),
        }
    }

    pub(super) fn same_declaration(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
            || self.bindings.len() == other.bindings.len()
                && self.attributes.len() == other.attributes.len()
                && self
                    .bindings
                    .iter()
                    .zip(other.bindings.iter())
                    .all(|(a, b)| {
                        (a.binding, a.stride, a.input_rate, a.divisor)
                            == (b.binding, b.stride, b.input_rate, b.divisor)
                    })
                && self
                    .attributes
                    .iter()
                    .zip(other.attributes.iter())
                    .all(|(a, b)| {
                        (a.location, a.binding, a.format, a.offset)
                            == (b.location, b.binding, b.format, b.offset)
                    })
    }

    pub(super) fn stride(&self, binding: u32) -> Option<u32> {
        self.bindings
            .iter()
            .find(|row| row.binding == binding)
            .map(|row| row.stride)
    }

    pub(super) fn generated_binding(&self, binding: u32) -> bool {
        // VUID-VkIndirectCommandsVertexBufferTokenEXT-vertexBindingUnit-11134
        // imposes a narrower domain than ordinary Vk vertex-binding labels.
        (binding as usize) < self.bindings.len()
    }

    pub(super) fn encode(&self, ctx: &Context, cmd: vk::CommandBuffer) {
        let input = ctx
            .renderer
            .vertex_input()
            .expect("enabled dynamic vertex input");
        unsafe { input.cmd_set_vertex_input(cmd, &self.bindings, &self.attributes) };
    }
}
