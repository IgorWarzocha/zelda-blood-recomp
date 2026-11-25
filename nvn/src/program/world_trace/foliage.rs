//! Selected ordered material and attachment receipts for the armed vegetation pair.
use crate::{
    DescriptorValue, DrawArgs, PhysicalSlice, Program, TextureView, commands::Op, execute::Launch,
    output::AttachmentSlot, readback::Release,
};
use std::fmt::Write;

type At = (u64, usize, usize);
const MAX_MESH: usize = 128;
const MAX_DESCRIPTORS: usize = 64;

#[derive(Default)]
pub(super) struct Trace {
    rows: String,
    mesh: usize,
    clipped: usize,
}

impl Trace {
    pub(super) fn note<'a>(
        &mut self,
        at: At,
        program: &Program,
        op: &'a Op,
        previous: &mut Option<(At, &'a Launch)>,
    ) {
        match op {
            Op::Launch(launch) => {
                *previous = Some((at, launch));
                let Some(draw) = launch.draw() else { return };
                let DrawArgs::MeshIndirect { source } = &draw.args else {
                    return;
                };
                if self.mesh == MAX_MESH {
                    self.clipped += 1;
                    return;
                }
                self.mesh += 1;
                let (pipe, _) = launch.probe_pipeline();
                let out = &mut self.rows;
                write!(
                    out,
                    "foliage_mesh at={at:?} native_arg={:?} gpu_gate={} precise_samples={} viewport={:?} scissor={:?}",
                    slice(source),
                    program.predicates_image_writes(),
                    launch.samples.is_some(),
                    draw.viewport,
                    draw.scissor
                )
                .unwrap();
                if let Some(d) = &draw.diagnostics {
                    for source in &d.sources {
                        write!(out, " source=").unwrap();
                        for byte in source {
                            write!(out, "{byte:02x}").unwrap();
                        }
                    }
                }
                if let Some(output) = &pipe.0.output {
                    output.attachment_slots(draw, |slot, view, writes| {
                        match slot {
                            AttachmentSlot::Color(index) => write!(out, " color{index}"),
                            AttachmentSlot::Depth => write!(out, " depth"),
                            AttachmentSlot::Stencil => write!(out, " stencil"),
                        }
                        .unwrap();
                        write!(out, "={writes}:").unwrap();
                        describe(out, view, at.0);
                    });
                }
                out.push('\n');
                views(out, at, launch);
            }
            Op::HostRead(Release::Dispatch(snapshot)) if snapshot.is_foliage_pair() => {
                let Some((launch_at, launch)) = previous.take() else {
                    writeln!(self.rows, "foliage_pass13 unavailable at={at:?} no launch").unwrap();
                    return;
                };
                if launch.kind() != "dispatch_indirect" {
                    writeln!(
                        self.rows,
                        "foliage_pass13 unavailable at={at:?} wrong launch"
                    )
                    .unwrap();
                    return;
                }
                writeln!(
                    self.rows,
                    "foliage_pass13 at={launch_at:?} capture_at={at:?} pipeline={:x} gpu_gate={}",
                    launch.probe_pipeline().0.identity(),
                    program.predicates_image_writes()
                )
                .unwrap();
                views(&mut self.rows, launch_at, launch);
            }
            _ => {}
        }
    }

    pub(super) fn report(self, output: &mut String) {
        writeln!(
            output,
            "foliage_mesh_rows={} clipped={} (gate declaration, not its result; attachment write role, not pixel coverage)",
            self.mesh, self.clipped
        )
        .unwrap();
        output.push_str(&self.rows);
    }
}

fn slice(s: &PhysicalSlice) -> (u64, u64, usize) {
    (
        s.address(),
        s.span.offset,
        s.allocation_witness().identity(),
    )
}

fn describe(out: &mut String, view: &TextureView, batch: u64) {
    let image = view.surface();
    let info = view.info();
    // This accepted batch may contain a later writer. Only an earlier batch
    // value proves a prior accepted writer; use world rows for same-batch order.
    write!(
        out,
        "{:#x}:{:?}:{:?}:{:?}:{:?}:{:?}:{:?}:prior_batch={:?}",
        image.identity(),
        info.format,
        info.kind,
        info.aspects,
        info.levels,
        info.layers,
        info.swizzle,
        image.last_write_value().filter(|&value| value < batch),
    )
    .unwrap();
}

fn views(out: &mut String, at: At, launch: &Launch) {
    if launch.needs_materials() {
        writeln!(
            out,
            "foliage_views unavailable at={at:?} unresolved material"
        )
        .unwrap();
        return;
    }
    let mut count = 0;
    for (material, bound) in launch.materials().iter().flatten().enumerate() {
        for descriptor in bound.diagnostic_descriptors() {
            if count == MAX_DESCRIPTORS {
                writeln!(
                    out,
                    "foliage_views clipped at={at:?} limit={MAX_DESCRIPTORS}"
                )
                .unwrap();
                return;
            }
            count += 1;
            let view = match &descriptor.value {
                DescriptorValue::Texture(view) | DescriptorValue::Combined(view, _) => Some(view),
                DescriptorValue::NullSampledImage => None,
                _ => continue,
            };
            write!(
                out,
                "foliage_view at={at:?} material={material} binding={} element={} write={} view=",
                descriptor.binding, descriptor.element, descriptor.write,
            )
            .unwrap();
            if let Some(view) = view {
                describe(out, view, at.0);
            } else {
                out.push_str("null");
            }
            out.push('\n');
        }
    }
}
