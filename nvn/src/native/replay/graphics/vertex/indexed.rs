//! Fixed fetch ranges proved by the immutable indices actually bound to a draw.
use super::super::{draw::Draw, enums};
use super::*;
use crate::native::DeviceSession;
mod summary;
pub(in crate::native::replay) use summary::IndexBounds;

struct Prepared {
    index: g::IndexBuffer,
    ranges: [Option<u64>; 16],
}

impl Executor {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native::replay::graphics) fn graphics_fixed_inputs(
        &mut self,
        runtime: &DeviceSession,
        state: &Snapshot,
        draw: &Draw,
        layout: &Layout,
        indirect: Option<g::IndirectBuffer>,
        mesh: bool,
        transients: &mut Vec<u64>,
        readonly: Option<&ReadOnlyInputs>,
    ) -> Result<(Vec<g::VertexBuffer>, Option<g::IndexBuffer>), Error> {
        let mut admission = std::mem::take(&mut self.native_input_admission);
        let result = (|| {
            let indexed = if draw.index.is_some()
                && indirect.is_none()
                && !mesh
                && let Some(readonly) = readonly
                && self
                    .command_cursor
                    .is_some_and(|command| !self.native_pointer_reads.contains_command(command))
            {
                self.prepare_cpu_indexed_inputs(runtime, state, draw, layout, transients, readonly)?
            } else {
                None
            };
            let vertices = self.graphics_vertices_layout(
                runtime,
                state,
                layout,
                transients,
                readonly,
                draw.index.is_none() && indirect.is_none() && !mesh,
                indexed.as_ref().map(|prepared| &prepared.ranges),
                indirect.is_some(),
                &mut admission,
            )?;
            let index = if let Some(prepared) = indexed {
                if prepared.ranges.iter().any(Option::is_some) {
                    self.native_index_bounds.prepared(state, &prepared.ranges);
                }
                Some(prepared.index)
            } else {
                self.graphics_index(
                    runtime,
                    state,
                    draw.index,
                    draw.count,
                    indirect,
                    transients,
                    readonly,
                    &mut admission,
                )?
            };
            Ok((vertices, index))
        })();
        // One owner loan covers every fixed input and survives all suspension
        // and failure paths. No receipt grants a later draw source authority.
        self.native_input_admission = admission;
        result
    }

    fn prepare_cpu_indexed_inputs(
        &mut self,
        runtime: &DeviceSession,
        state: &Snapshot,
        draw: &Draw,
        layout: &Layout,
        transients: &mut Vec<u64>,
        readonly: &ReadOnlyInputs,
    ) -> Result<Option<Prepared>, Error> {
        let Some((address, kind)) = draw.index else {
            return Ok(None);
        };
        // Widening, unsupported formats and custom restart keep their original
        // path and diagnostics, as do unknown GPU-selected counts/base vertices.
        let Ok((ty, stride)) = enums::index(kind) else {
            return Ok(None);
        };
        let restart = match stride {
            1 => u8::MAX as u32,
            2 => u16::MAX as u32,
            _ => u32::MAX,
        };
        if stride == 1 && !self.gpu.supports_uint8_indices()
            || state.restart.is_some_and(|value| value != restart)
        {
            return Ok(None);
        }
        let range = Range {
            address,
            size: u64::from(draw.count) * stride,
        };
        // A recorded input failure is not evidence for a fetch prefix.
        // Let ordinary admission report it after the vertex streams.
        if runtime.captured_storage_failure(range)?.is_some() {
            return Ok(None);
        }
        // Probe only for eligibility. GPU owners retain the original
        // vertex-before-index admission; this probe grants no source authority.
        let Some((probe, prepared)) = self.probe_queued_input_plan_with_witness(runtime, range)?
        else {
            return Ok(None);
        };
        if probe.single_cpu_input(range.size).is_none() {
            return Ok(None);
        }
        drop(probe);
        let mapping = runtime.pool_catalog()?.mapping_generation();
        let prepared = prepared.filter(|(generation, _)| *generation == mapping);
        let source = match prepared {
            Some((_, span)) => self.range_source_span(runtime, span)?,
            None => self.range_source(runtime, range)?,
        };
        let binding = source.binding();
        if binding.2 != range.size {
            return Ok(None);
        }
        // Source gates can install producers or invalidate a CPU capture.
        // Select again afterwards, and bind exactly this admitted selection.
        let plan = self.queued_input_plan_prepared(runtime, range, prepared)?;
        let Some(part) = plan.single_cpu_input(binding.2) else {
            return Ok(None);
        };
        let Some((buffer, offset, size)) =
            readonly.binding(self, runtime, InputKind::Index, binding, &plan, transients)?
        else {
            return Ok(None);
        };
        source.replaced_by_immutable();
        self.native_index_bounds
            .used_probe_mapping(prepared.is_some());
        // Only inspect a source after direct binding succeeds. Large,
        // misaligned or aliased index inputs never pay for a futile scan.
        let ranges = self
            .native_index_bounds
            .get(part, stride, state.restart)
            .and_then(|(minimum, maximum)| adjusted_maximum(minimum, maximum, draw.base_vertex))
            .map(|maximum| fetch_ranges(state, layout, draw, maximum))
            .unwrap_or([None; 16]);
        Ok(Some(Prepared {
            index: g::IndexBuffer {
                buffer,
                offset,
                size,
                kind: ty,
            },
            ranges,
        }))
    }
}

fn adjusted_maximum(minimum: u32, maximum: u32, base_vertex: i32) -> Option<u64> {
    let minimum = i64::from(minimum) + i64::from(base_vertex);
    let maximum = i64::from(maximum) + i64::from(base_vertex);
    (minimum >= 0 && maximum <= i64::from(u32::MAX)).then_some(maximum as u64)
}

fn fetch_ranges(state: &Snapshot, layout: &Layout, draw: &Draw, maximum: u64) -> [Option<u64>; 16] {
    let mut ranges = [None; 16];
    for binding in &layout.bindings {
        let stream = binding.binding as usize;
        let Some(range) = ranges.get_mut(stream) else {
            continue;
        };
        let element = match binding.input_rate {
            v::VertexInputRate::VERTEX => Some(maximum),
            v::VertexInputRate::INSTANCE => u64::from(draw.first_instance)
                .checked_add(u64::from(draw.instances))
                .and_then(|end| end.checked_sub(1)),
            _ => None,
        };
        let mut end = Some(0);
        for attribute in layout
            .attributes
            .iter()
            .filter(|attribute| attribute.binding == binding.binding)
        {
            let fetch_end = element
                .and_then(|element| element.checked_mul(u64::from(binding.stride)))
                .and_then(|offset| offset.checked_add(u64::from(attribute.offset)))
                .and_then(|offset| offset.checked_add(format_size(attribute.format)?));
            end = end
                .zip(fetch_end)
                .map(|(previous, next)| previous.max(next));
        }
        // Keep the original address and vertex indices. Only the unused tail
        // disappears; neither baseVertex nor shader VertexIndex is rebased.
        *range = end.filter(|&end| end != 0 && end <= state.vertices[stream].size);
    }
    ranges
}

fn format_size(format: v::Format) -> Option<u64> {
    Some(match format.as_raw() {
        9..=15 => 1,
        16..=22 | 70..=76 => 2,
        23..=36 => 3,
        37..=69 | 77..=83 | 98..=100 | 122..=123 => 4,
        84..=90 => 6,
        91..=97 | 101..=103 => 8,
        104..=106 => 12,
        107..=109 => 16,
        _ => return None,
    })
}
