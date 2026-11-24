//! A retained, device-independent vertex fetch declaration, separate from PSOs
//! and the live buffer owner for each binding.
use crate::{Error, GpuCaps, context::Context};
use ash::vk;

pub struct VertexInput {
    bindings: Box<[vk::VertexInputBindingDescription2EXT<'static>]>,
    attributes: Box<[vk::VertexInputAttributeDescription2EXT<'static>]>,
    fetch: Box<[Fetch]>,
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
        let mut declared =
            Vec::<vk::VertexInputBindingDescription2EXT<'static>>::with_capacity(bindings.len());
        let mut fetch = Vec::with_capacity(bindings.len());
        for binding in bindings {
            if binding.binding >= limits.max_vertex_input_bindings
                || binding.stride > limits.max_vertex_input_binding_stride
                || declared.iter().any(|row| row.binding == binding.binding)
                || !matches!(
                    binding.input_rate,
                    vk::VertexInputRate::VERTEX | vk::VertexInputRate::INSTANCE
                )
            {
                return Err(Error::Invalid("invalid dynamic vertex input"));
            }
            declared.push(
                vk::VertexInputBindingDescription2EXT::default()
                    .binding(binding.binding)
                    .stride(binding.stride)
                    .input_rate(binding.input_rate)
                    .divisor(1),
            );
            fetch.push(Some(Fetch {
                binding: binding.binding,
                stride: u64::from(binding.stride),
                instance: binding.input_rate == vk::VertexInputRate::INSTANCE,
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
            let Some(width) = format_bytes(attribute.format) else {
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
    start: u64,
    end: u64,
}

impl Fetch {
    fn window(&self, args: &crate::DrawArgs) -> Option<std::ops::Range<u64>> {
        use crate::DrawArgs::*;
        let (first, count) = match (self.instance, args) {
            (
                false,
                Direct {
                    first,
                    count,
                    instances,
                    ..
                },
            ) if *instances != 0 => (*first, *count),
            (
                true,
                Direct {
                    first_instance,
                    instances,
                    count,
                    ..
                }
                | Indexed {
                    first_instance,
                    instances,
                    count,
                    ..
                },
            ) if *count != 0 => (*first_instance, *instances),
            _ => return None,
        };
        let last = first.checked_add(count.checked_sub(1)?)?;
        let start = u64::from(first)
            .checked_mul(self.stride)?
            .checked_add(self.start)?;
        let end = u64::from(last)
            .checked_mul(self.stride)?
            .checked_add(self.end)?;
        Some(start..end)
    }
}

// Core VkFormat values with fixed vertex-element widths. Unknown extension
// formats retain the original whole binding rather than guessing.
fn format_bytes(format: vk::Format) -> Option<u64> {
    Some(match format.as_raw() {
        1 | 9..=15 => 1,
        2..=8 | 16..=22 | 70..=76 => 2,
        23..=36 => 3,
        37..=69 | 77..=83 | 98..=100 | 122..=123 => 4,
        84..=90 => 6,
        91..=97 | 101..=103 | 110..=112 => 8,
        104..=106 => 12,
        107..=109 | 113..=115 => 16,
        116..=118 => 24,
        119..=121 => 32,
        _ => return None,
    })
}
