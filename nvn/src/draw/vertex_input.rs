//! A retained scalar vertex declaration, admitted once on its native device.
//! Live vertex buffers and draw arguments remain invocation operands.
use crate::{Error, Preparation, context::Context};
use ash::vk;
use std::sync::Arc;

pub struct VertexInput {
    bindings: Box<[vk::VertexInputBindingDescription2EXT<'static>]>,
    attributes: Box<[vk::VertexInputAttributeDescription2EXT<'static>]>,
    fetch: Box<[Fetch]>,
    owner: u64,
    needs_zero_first_instance: bool,
}

/// Original scalar declaration lent to recorded command state. It owns no device
/// resources and can qualify an equal declaration from a different host owner.
pub(crate) struct VertexDeclaration {
    input: Arc<VertexInput>,
}

impl VertexDeclaration {
    pub(crate) fn matches(&self, input: &VertexInput) -> bool {
        self.input.same_declaration(input)
    }

    pub(crate) fn charge(&self) -> (usize, u64) {
        let bytes = std::mem::size_of::<VertexInput>()
            + 2 * std::mem::size_of::<usize>()
            + std::mem::size_of_val(self.input.bindings.as_ref())
            + std::mem::size_of_val(self.input.attributes.as_ref())
            + std::mem::size_of_val(self.input.fetch.as_ref());
        (Arc::as_ptr(&self.input) as usize, bytes as u64)
    }
}

// These structs' pNext fields are null and never exposed to a mutating caller.
unsafe impl Send for VertexInput {}
unsafe impl Sync for VertexInput {}

impl VertexInput {
    pub(crate) fn diagnostic_rows(
        &self,
    ) -> (
        &[vk::VertexInputBindingDescription2EXT<'static>],
        &[vk::VertexInputAttributeDescription2EXT<'static>],
    ) {
        (&self.bindings, &self.attributes)
    }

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
        let mut fetch = Vec::with_capacity(bindings.len());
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
            fetch.push(Some(Fetch {
                binding: binding.binding,
                stride: u64::from(binding.stride),
                instance: binding.input_rate == vk::VertexInputRate::INSTANCE,
                divisor,
                start: u64::MAX,
                end: 0,
            }));
        }
        let mut declared_attributes =
            Vec::<vk::VertexInputAttributeDescription2EXT<'static>>::with_capacity(
                attributes.len(),
            );
        for attribute in attributes {
            let Some(index) = declared
                .iter()
                .position(|row| row.binding == attribute.binding)
            else {
                return Err(Error::Invalid("invalid dynamic vertex input"));
            };
            if attribute.location >= limits.max_vertex_input_attributes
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
            let Some(row) = &mut fetch[index] else {
                continue;
            };
            let Some(width) = native_vk::graphics::vertex_format_bytes(attribute.format) else {
                // Unknown extension formats keep the whole binding. A missing
                // width drops the narrowed window for that binding.
                fetch[index] = None;
                continue;
            };
            let offset = u64::from(attribute.offset);
            row.start = row.start.min(offset);
            row.end = row.end.max(offset + width);
        }
        Ok(Self {
            fetch: fetch
                .into_iter()
                .flatten()
                .filter(|row| row.start < row.end)
                .collect(),
            bindings: declared.into(),
            attributes: declared_attributes.into(),
            owner: device.context().renderer.trace_owner(),
            needs_zero_first_instance,
        })
    }

    pub(crate) fn declaration(self: &Arc<Self>) -> VertexDeclaration {
        VertexDeclaration {
            input: self.clone(),
        }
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

    /// Bounds of fetches implied by the actual draw, not the size of the bound
    /// allocation. Index-dependent vertex numbers remain on the device.
    pub(crate) fn fetch_window(
        &self,
        binding: u32,
        args: &crate::DrawArgs,
    ) -> Option<std::ops::Range<u64>> {
        self.fetch
            .iter()
            .find(|f| f.binding == binding)?
            .window(args)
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

struct Fetch {
    binding: u32,
    stride: u64,
    instance: bool,
    divisor: u32,
    start: u64,
    end: u64,
}

impl Fetch {
    fn window(&self, args: &crate::DrawArgs) -> Option<std::ops::Range<u64>> {
        use crate::DrawArgs::*;
        let (first, count) = match (self.instance, args) {
            (
                false,
                Direct(vk::DrawIndirectCommand {
                    first_vertex: first,
                    vertex_count: count,
                    instance_count: instances,
                    ..
                }),
            ) if *instances != 0 => (*first, *count),
            (
                true,
                Direct(vk::DrawIndirectCommand {
                    first_instance,
                    instance_count: instances,
                    vertex_count: count,
                    ..
                })
                | Indexed(vk::DrawIndexedIndirectCommand {
                    first_instance,
                    instance_count: instances,
                    index_count: count,
                    ..
                }),
            ) if *count != 0 => (*first_instance, *instances),
            _ => return None,
        };
        let step = count.checked_sub(1)?;
        // Vulkan divides the relative instance, then adds firstInstance.
        let last = first.checked_add(if self.instance {
            step / self.divisor
        } else {
            step
        })?;
        let start = u64::from(first)
            .checked_mul(self.stride)?
            .checked_add(self.start)?;
        let end = u64::from(last)
            .checked_mul(self.stride)?
            .checked_add(self.end)?;
        Some(start..end)
    }
}
