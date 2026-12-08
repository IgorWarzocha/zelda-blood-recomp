//! A retained scalar vertex declaration, admitted once on its native device.
//! Live vertex buffers and draw arguments remain invocation operands.
use crate::{Error, Preparation, context::Context};
use ash::vk;

pub struct VertexInput {
    bindings: Box<[vk::VertexInputBindingDescription2EXT<'static>]>,
    attributes: Box<[vk::VertexInputAttributeDescription2EXT<'static>]>,
    owner: u64,
    needs_zero_first_instance: bool,
}

// These structs' pNext fields are null and never exposed to a mutating caller.
unsafe impl Send for VertexInput {}
unsafe impl Sync for VertexInput {}

impl VertexInput {
    pub fn new(
        device: &Preparation,
        bindings: &[vk::VertexInputBindingDescription],
        attributes: &[vk::VertexInputAttributeDescription],
    ) -> Result<Self, Error> {
        Self::with_divisors(device, bindings, attributes, &[])
    }

    /// Divisors follow the original binding order. An empty slice means one.
    pub fn with_divisors(
        device: &Preparation,
        bindings: &[vk::VertexInputBindingDescription],
        attributes: &[vk::VertexInputAttributeDescription],
        divisors: &[u32],
    ) -> Result<Self, Error> {
        let caps = device.caps();
        let limits = &caps.limits;
        if !caps.dynamic_vertex_input
            || bindings.len() > limits.max_vertex_input_bindings as usize
            || attributes.len() > limits.max_vertex_input_attributes as usize
            || !divisors.is_empty() && divisors.len() != bindings.len()
        {
            return Err(Error::Invalid("invalid dynamic vertex input declaration"));
        }
        let mut declared =
            Vec::<vk::VertexInputBindingDescription2EXT<'static>>::with_capacity(bindings.len());
        let mut needs_zero_first_instance = false;
        for (index, binding) in bindings.iter().enumerate() {
            let divisor = divisors.get(index).copied().unwrap_or(1);
            if binding.binding >= limits.max_vertex_input_bindings
                || binding.stride > limits.max_vertex_input_binding_stride
                || declared.iter().any(|row| row.binding == binding.binding)
                || !matches!(
                    binding.input_rate,
                    vk::VertexInputRate::VERTEX | vk::VertexInputRate::INSTANCE
                )
                || divisor == 0
                || divisor > caps.vertex_divisors.max_divisor
                || divisor != 1 && binding.input_rate != vk::VertexInputRate::INSTANCE
            {
                return Err(Error::Invalid("invalid dynamic vertex input"));
            }
            declared.push(
                vk::VertexInputBindingDescription2EXT::default()
                    .binding(binding.binding)
                    .stride(binding.stride)
                    .input_rate(binding.input_rate)
                    .divisor(divisor),
            );
            needs_zero_first_instance |=
                divisor != 1 && !caps.vertex_divisors.nonzero_first_instance;
        }
        let mut declared_attributes =
            Vec::<vk::VertexInputAttributeDescription2EXT<'static>>::with_capacity(
                attributes.len(),
            );
        for attribute in attributes {
            if !declared.iter().any(|row| row.binding == attribute.binding)
                || attribute.location >= limits.max_vertex_input_attributes
                || attribute.offset > limits.max_vertex_input_attribute_offset
                || attribute.format == vk::Format::UNDEFINED
                || declared_attributes
                    .iter()
                    .any(|row| row.location == attribute.location)
            {
                return Err(Error::Invalid("invalid dynamic vertex input"));
            }
            if !device
                .context()
                .renderer
                .vertex_format_supported(attribute.format)
            {
                return Err(Error::Invalid("unsupported dynamic vertex format"));
            }
            declared_attributes.push(
                vk::VertexInputAttributeDescription2EXT::default()
                    .location(attribute.location)
                    .binding(attribute.binding)
                    .format(attribute.format)
                    .offset(attribute.offset),
            );
        }
        Ok(Self {
            bindings: declared.into(),
            attributes: declared_attributes.into(),
            owner: device.context().renderer.trace_owner(),
            needs_zero_first_instance,
        })
    }

    pub(crate) fn check(&self, ctx: &Context, args: &crate::DrawArgs) -> Result<(), Error> {
        if self.owner != ctx.renderer.trace_owner() {
            return Err(Error::WrongDevice);
        }
        if self.needs_zero_first_instance {
            let zero = match args {
                crate::DrawArgs::Direct(args) => args.first_instance == 0,
                crate::DrawArgs::Indexed(args) => args.first_instance == 0,
                crate::DrawArgs::Indirect { .. } => false,
                _ => true,
            };
            if !zero {
                return Err(Error::Invalid(
                    "vertex divisor requires proved zero first instance",
                ));
            }
        }
        Ok(())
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

    pub(super) fn encode(&self, ctx: &Context, cmd: vk::CommandBuffer) {
        let input = ctx
            .renderer
            .vertex_input()
            .expect("enabled dynamic vertex input");
        unsafe { input.cmd_set_vertex_input(cmd, &self.bindings, &self.attributes) };
    }
}
