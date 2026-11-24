use super::{super::GameRenderer, DrawPacket, pipeline::Pipeline};
use crate::Error;
use ash::vk;

pub(super) fn format_size(format: vk::Format) -> Result<u64, Error> {
    super::vertex_format_bytes(format).ok_or(Error::Unsupported)
}

/// Immutable fetch geometry belongs to the admitted pipeline. The aggregate
/// admits the usual valid draw; original rows retain ordered fault details.
pub(super) struct Fetch {
    pub binding: vk::VertexInputBindingDescription,
    attributes: Box<[(vk::VertexInputAttributeDescription, Result<u64, Error>)]>,
    end: Option<u64>,
}

impl Fetch {
    pub(super) fn admit(
        bindings: &[vk::VertexInputBindingDescription],
        attributes: &[vk::VertexInputAttributeDescription],
        sizes: &[Result<u64, Error>],
    ) -> Vec<Self> {
        bindings
            .iter()
            .map(|binding| {
                let attributes: Box<[_]> = attributes
                    .iter()
                    .copied()
                    .zip(sizes.iter().copied())
                    .filter(|(attribute, _)| attribute.binding == binding.binding)
                    .collect();
                let end = attributes.iter().try_fold(0, |end, (attribute, size)| {
                    Some(end.max(u64::from(attribute.offset) + size.ok()?))
                });
                Self {
                    binding: *binding,
                    attributes,
                    end,
                }
            })
            .collect()
    }
}
impl GameRenderer {
    /// Inspect only this draw's indices, once. Missing prerequisites suppress
    /// dependent range checks, never checks on other bindings or attributes.
    pub(super) fn validate_vertices(
        &self,
        packet: &DrawPacket<'_>,
        pipeline: Option<&Pipeline>,
        validation: &mut super::draw::preflight::Validation,
    ) {
        let empty = packet.indirect.is_none() && (packet.count == 0 || packet.instances == 0);
        let max_vertex = if let Some(index) = &packet.index {
            let stride = match index.kind {
                vk::IndexType::UINT8_EXT if self.logical.index_type_uint8 => Some(1u64),
                vk::IndexType::UINT16 => Some(2u64),
                vk::IndexType::UINT32 => Some(4),
                _ => {
                    validation.require(
                        false,
                        Error::Unsupported,
                        format_args!("index unsupported_kind={:?}", index.kind),
                    );
                    None
                }
            };
            let buffer = self.buffers.get(&index.buffer);
            validation.require(
                buffer.is_some(),
                Error::Missing,
                format_args!("index buffer={:#x} missing", index.buffer),
            );
            if let Some(stride) = stride {
                validation.require(
                    index.offset % stride == 0,
                    Error::Memory,
                    format_args!("index offset_alignment stride={stride}"),
                );
                // GPU-owned firstIndex/count cannot be inspected on the CPU.
                // Validate the published mapped index extent instead.
                let start = index.offset.checked_add(if packet.indirect.is_some() {
                    0
                } else {
                    u64::from(packet.first) * stride
                });
                let end = start.and_then(|n| {
                    n.checked_add(if packet.indirect.is_some() {
                        index.size
                    } else {
                        u64::from(packet.count) * stride
                    })
                });
                validation.index_range = start.zip(end);
                validation.require(
                    end.is_some(),
                    Error::Memory,
                    format_args!("index range_overflow"),
                );
                if let (Some(buffer), Some(start), Some(end)) = (buffer, start, end) {
                    validation.require(
                        start >= index.offset
                            && start <= end
                            && end <= buffer.size
                            && index
                                .offset
                                .checked_add(index.size)
                                .is_some_and(|limit| end <= limit && limit <= buffer.size),
                        Error::Memory,
                        format_args!(
                            "index range_outside_buffer start={start} end={end} buffer_size={}",
                            buffer.size
                        ),
                    );
                    // Indices live in device-local storage, including CPU
                    // inputs uploaded in the submission prologue. Never map
                    // or download them just for speculative diagnostics.
                    // Allocation and declared binding bounds remain checked.
                    None
                } else {
                    None
                }
            } else {
                None
            }
        } else if packet.indirect.is_some() || empty {
            None
        } else {
            let end = u64::from(packet.first)
                .checked_add(u64::from(packet.count))
                .and_then(|n| n.checked_sub(1));
            validation.require(
                end.is_some(),
                Error::Memory,
                format_args!("vertex draw_range_overflow"),
            );
            end
        };
        validation.max_vertex = max_vertex;
        // Registry existence and duplicate bindings are knowable without a pipeline.
        for (i, bound) in packet.vertices.iter().enumerate() {
            let buffer = self.buffers.get(&bound.buffer);
            validation.require(
                buffer.is_some(),
                Error::Missing,
                format_args!(
                    "vertex[{i}] binding={} buffer={:#x} missing",
                    bound.binding, bound.buffer
                ),
            );
            validation.require(
                !packet.vertices[..i]
                    .iter()
                    .any(|b| b.binding == bound.binding),
                Error::Pipeline,
                format_args!("vertex[{i}] duplicate_binding={}", bound.binding),
            );
            if let Some(buffer) = buffer {
                validation.require(
                    bound.size != 0
                        && bound
                            .offset
                            .checked_add(bound.size)
                            .is_some_and(|end| end <= buffer.size),
                    Error::Memory,
                    format_args!(
                        "vertex[{i}] published_range offset={} size={} allocation_size={}",
                        bound.offset, bound.size, buffer.size
                    ),
                );
            }
        }
        let Some(pipeline) = pipeline else { return };
        // Binding uniqueness, attribute linkage and format width were admitted
        // with the executable. This draw only checks the buffers it supplies.
        for fetch in &pipeline.vertex_fetch {
            let binding = &fetch.binding;
            let mut bounds = packet
                .vertices
                .iter()
                .filter(|v| v.binding == binding.binding);
            let first = bounds.next();
            validation.require(
                first.is_some(),
                Error::Missing,
                format_args!("vertex binding={} unbound", binding.binding),
            );
            let first_buffer = first.and_then(|bound| {
                self.buffers
                    .get(&bound.buffer)
                    .map(|buffer| (bound, buffer))
            });
            // Bindings are unique on the admitted route. Preserve duplicate
            // diagnostics without allocating a list for ordinary draws.
            let duplicate = bounds.next();
            let remainder = duplicate.into_iter().chain(bounds);
            let element = match binding.input_rate {
                vk::VertexInputRate::VERTEX => max_vertex,
                vk::VertexInputRate::INSTANCE if packet.indirect.is_some() || empty => None,
                vk::VertexInputRate::INSTANCE => {
                    Some(u64::from(packet.first_instance) + u64::from(packet.instances) - 1)
                }
                _ => {
                    validation.require(
                        false,
                        Error::Unsupported,
                        format_args!(
                            "vertex binding={} unsupported_input_rate={:?}",
                            binding.binding, binding.input_rate
                        ),
                    );
                    None
                }
            }
            .unwrap_or(0);
            let stride_offset = element.checked_mul(u64::from(binding.stride));
            if let Some(end) = fetch.end {
                // No fetch occurs for a direct zero-count draw. Binding and
                // allocation admission above still applies, as do draw effects.
                if empty
                    || duplicate.is_none()
                        && first_buffer.is_some_and(|(bound, buffer)| {
                            stride_offset
                                .and_then(|n| n.checked_add(end))
                                .is_some_and(|n| {
                                    n <= bound.size
                                        && bound
                                            .offset
                                            .checked_add(n)
                                            .is_some_and(|n| n <= buffer.size)
                                })
                        })
                {
                    continue;
                }
            }
            for &(attribute, size) in &fetch.attributes {
                validation.require(
                    size.is_ok(),
                    Error::Unsupported,
                    format_args!(
                        "vertex location={} binding={} unsupported_format={:?}",
                        attribute.location, attribute.binding, attribute.format
                    ),
                );
                let Ok(size) = size else { continue };
                if empty {
                    continue;
                }
                let extra_buffers = remainder.clone().filter_map(|bound| {
                    self.buffers
                        .get(&bound.buffer)
                        .map(|buffer| (bound, buffer))
                });
                for (bound, buffer) in first_buffer.into_iter().chain(extra_buffers) {
                    let end = stride_offset
                        .and_then(|n| n.checked_add(bound.offset))
                        .and_then(|n| n.checked_add(u64::from(attribute.offset)))
                        .and_then(|n| n.checked_add(size));
                    validation.require(end.is_some_and(|n| n <= buffer.size && bound.offset.checked_add(bound.size).is_some_and(|limit| n <= limit)), Error::Memory, format_args!("vertex location={} binding={} range end={end:?} buffer_size={} published_size={} element={element} stride={} attribute_offset={} format_size={size}", attribute.location, binding.binding, buffer.size, bound.size, binding.stride, attribute.offset));
                }
            }
        }
        for bound in packet.vertices {
            validation.require(
                pipeline
                    .vertex_bindings
                    .iter()
                    .any(|b| b.binding == bound.binding),
                Error::Pipeline,
                format_args!("vertex undeclared_binding={}", bound.binding),
            );
        }
    }
}
