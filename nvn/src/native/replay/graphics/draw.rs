use super::super::Range;
use super::{Error, Executor, Runtime, enums};
use crate::record::Body;
use vk::graphics::{self as g, api as v};

pub(super) use draw_stream::Draw;
fn nonnegative(value: i32) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| Error::Argument)
}
impl Executor {
    pub(super) fn draw_graphics(&mut self, runtime: &Runtime, body: &Body) -> Result<(), Error> {
        let mut phase = "decode-draw";
        let mut stage = None;
        let result = self.draw_graphics_inner(runtime, body, &mut phase, &mut stage);
        if let Err(error) = &result {
            self.graphics_failure(runtime, body, phase, stage, error);
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn graphics_index(
        &mut self,
        runtime: &Runtime,
        state: &super::state::Snapshot,
        index: Option<(u64, i32)>,
        count: u32,
        indirect: Option<g::IndirectBuffer>,
        transients: &mut Vec<u64>,
        readonly: Option<&super::super::native_shader::ReadOnlyInputs>,
        admission: &mut super::super::native_shader::Admission,
    ) -> Result<Option<g::IndexBuffer>, Error> {
        Ok(if let Some((address, kind)) = index {
            let (mut ty, stride) = enums::index(kind)?;
            if state.restart.is_some_and(|restart| {
                restart
                    != match stride {
                        1 => 255,
                        2 => 65535,
                        _ => u32::MAX,
                    }
            }) {
                return Err(Error::Unsupported(
                    "NVN custom primitive restart index".into(),
                ));
            }
            // Without a CPU argument decode, publish the contiguous mapped
            // tail. firstIndex remains relative to this original binding.
            let size = if indirect.is_some() {
                0
            } else {
                u64::from(count)
                    .checked_mul(stride)
                    .ok_or(Error::Argument)?
            };
            let (buffer, offset, size) = if stride == 1 && !self.gpu.supports_uint8_indices() {
                if let Some(error) = runtime.captured_storage_failure(Range { address, size })? {
                    return Err(error.context("queued UINT8 index input before widening"));
                }
                ty = v::IndexType::UINT16;
                self.materialize_texture_address(runtime, address, size)?;
                let bytes = runtime
                    .uniform_read(address, usize::try_from(size).map_err(|_| Error::Argument)?)?;
                let expanded: Vec<_> = bytes
                    .iter()
                    .flat_map(|&b| {
                        if b == 255 && state.restart.is_some() {
                            u16::MAX.to_le_bytes()
                        } else {
                            u16::from(b).to_le_bytes()
                        }
                    })
                    .collect();
                self.transient(&expanded, transients)?
            } else {
                // Preserve GPU-produced indices and their dependencies through
                // the same resident buffer path as uint16/uint32 indices.
                // UINT8 uses 0xff restart directly; only widening remaps it.
                self.fixed_buffer_input(
                    runtime,
                    Range { address, size },
                    transients,
                    readonly.filter(|_| indirect.is_none()),
                    super::super::native_shader::InputKind::Index,
                    indirect.is_some(),
                    admission,
                )?
            };
            Some(g::IndexBuffer {
                buffer,
                offset,
                size,
                kind: ty,
            })
        } else {
            None
        })
    }

    fn draw_graphics_inner(
        &mut self,
        runtime: &Runtime,
        body: &Body,
        phase: &mut &'static str,
        _stage_index: &mut Option<usize>,
    ) -> Result<(), Error> {
        let mut timing = super::super::phase_profile::Span::begin("draw", "decode-draw");
        let mut indirect = None;
        let draw = match body {
            Body::Draw(d) => Draw {
                primitive: d.primitive,
                count: nonnegative(d.count)?,
                instances: nonnegative(d.instances)?.max(1),
                first: nonnegative(d.first)?,
                base_vertex: 0,
                first_instance: nonnegative(d.base_instance)?,
                index: None,
            },
            Body::DrawIdx(d) => Draw {
                primitive: d.primitive,
                count: nonnegative(d.count)?,
                instances: nonnegative(d.instances)?.max(1),
                first: 0,
                base_vertex: d.base_vertex,
                first_instance: nonnegative(d.base_instance)?,
                index: Some((d.index_buffer.value(), d.index_type)),
            },
            Body::DrawIdxInd(d) => {
                let (_, stride) = enums::index(d.index_type)?;
                let index_span = runtime.gpu_contiguous(d.index_buffer.value())?;
                let reason = if !self.gpu.supports_indirect_first_instance() {
                    Some("drawIndirectFirstInstance-unavailable")
                } else if stride == 1 && !self.gpu.supports_uint8_indices() {
                    Some("uint8-needs-CPU-widening")
                } else if index_span.offset % stride != 0 || index_span.size < stride {
                    Some("incompatible-index-mapping")
                } else {
                    indirect = self.indirect_arguments(runtime, d.indirect.value(), 20)?;
                    indirect
                        .is_none()
                        .then_some("unaligned-or-noncontiguous-arguments")
                };
                if let Some(reason) = reason {
                    super::super::indirect::report("draw", false, reason);
                } else {
                    super::super::indirect::report("draw", true, "resident-arguments");
                }
                if indirect.is_some() {
                    Draw {
                        primitive: d.primitive,
                        // Host placeholders only; the hardware consumes all five words.
                        count: 1,
                        instances: 1,
                        first: 0,
                        base_vertex: 0,
                        first_instance: 0,
                        index: Some((d.index_buffer.value(), d.index_type)),
                    }
                } else {
                    self.materialize_texture_address(runtime, d.indirect.value(), 20)?;
                    let bytes = runtime.gpu_read(d.indirect.value(), 20)?;
                    let u = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
                    let (_, stride) = enums::index(d.index_type)?;
                    Draw {
                        primitive: d.primitive,
                        count: u(0),
                        instances: u(4),
                        first: 0,
                        base_vertex: u(12) as i32,
                        first_instance: u(16),
                        index: Some((
                            d.index_buffer
                                .value()
                                .checked_add(u64::from(u(8)) * stride)
                                .ok_or(Error::Argument)?,
                            d.index_type,
                        )),
                    }
                }
            }
            _ => return Err(Error::Argument),
        };
        self.issue_geometry(runtime, &draw, indirect, phase, &mut timing)
    }

    pub(in crate::native::replay) fn linked_draw(
        &mut self,
        runtime: &Runtime,
        body: &Body,
        draw: &Draw,
    ) -> Result<(), Error> {
        let mut phase = "linked-draw";
        let mut timing = super::super::phase_profile::Span::begin("draw", phase);
        let result = self.issue_geometry(runtime, draw, None, &mut phase, &mut timing);
        if let Err(error) = &result {
            self.graphics_failure(runtime, body, phase, None, error);
        }
        result
    }

    fn issue_geometry(
        &mut self,
        runtime: &Runtime,
        draw: &Draw,
        indirect: Option<g::IndirectBuffer>,
        phase: &mut &'static str,
        timing: &mut super::super::phase_profile::Span,
    ) -> Result<(), Error> {
        if draw.count == 0 || draw.instances == 0 {
            return Ok(());
        }
        let state = self.graphics.snapshot.clone();
        self.graphics.base_instance = draw.first_instance;
        if state.render && state.condition.is_some() {
            timing.mark(phase, "conditional-render-read");
        }
        if !self.graphics_render_gate(runtime, state.render, state.condition)? {
            return Ok(());
        }
        if state.restart.is_some() && draw.index.is_none() {
            timing.mark(phase, "nonindexed-primitive-restart");
            return Err(Error::Unsupported(
                "NVN nonindexed primitive restart".into(),
            ));
        }
        self.graphics_draw_native(runtime, &state, draw, indirect, None)
    }
}

pub(super) fn scissor(state: &super::state::Snapshot, area: v::Rect2D) -> Result<v::Rect2D, Error> {
    let Some(scissor) = state.scissor else {
        return Ok(area);
    };
    if scissor.width < 0 || scissor.height < 0 {
        return Err(Error::Argument);
    }
    let x = i64::from(scissor.x).clamp(0, i64::from(area.extent.width));
    let y = i64::from(scissor.y).clamp(0, i64::from(area.extent.height));
    let right =
        (i64::from(scissor.x) + i64::from(scissor.width)).clamp(x, i64::from(area.extent.width));
    let bottom =
        (i64::from(scissor.y) + i64::from(scissor.height)).clamp(y, i64::from(area.extent.height));
    Ok(v::Rect2D {
        offset: v::Offset2D {
            x: x as i32,
            y: y as i32,
        },
        extent: v::Extent2D {
            width: (right - x) as u32,
            height: (bottom - y) as u32,
        },
    })
}
