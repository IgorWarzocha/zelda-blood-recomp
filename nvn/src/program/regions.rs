//! Executable draw regions keep invocation records on the device. Exact input
//! unions are admitted once per region; real observations and dependencies cut it.
pub(super) mod executable;
mod identity;
use super::{
    encode::synchronize_buffers,
    images::Images,
    rendering::{Cut, Rendering},
};
use crate::{
    Error,
    commands::Op,
    context::Context,
    execute::{DrawScope, ImageUse, Launch},
    generated::Run,
    hazards::{Hazards, Scope, Use, Uses},
};
use ash::vk;
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

#[derive(Clone, Copy)]
pub(super) struct Entry<'a> {
    pub source: usize,
    pub op: &'a Op,
    pub gate: Option<&'a crate::predicate::Gate>,
    pub report_cut: bool,
}

pub(super) struct Region<'a> {
    launches: Vec<&'a Launch>,
    gate: Option<&'a crate::predicate::Gate>,
    pub run: Arc<Run>,
    buffers: Vec<Use>,
    images: Vec<ImageUse>,
}

#[derive(Default)]
pub(super) struct Regions<'a> {
    pub selected: BTreeMap<usize, Region<'a>>,
    // Candidates, regions, draws, argument bytes, unsupported, fixed state,
    // query/predicate owner, dependency, singleton and dynamic record leases.
    pub work: [u64; 10],
    pub refusals: [u64; 9],
}

fn same_gate(a: Option<&crate::predicate::Gate>, b: Option<&crate::predicate::Gate>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => std::ptr::eq(a, b),
        _ => false,
    }
}

fn same_samples(a: &Launch, b: &Launch) -> bool {
    match (&a.samples, &b.samples) {
        (None, None) => true,
        (Some(a), Some(b)) => a.same(b),
        _ => false,
    }
}

fn independent(launch: &Launch) -> bool {
    // Direct records may change every address. Each current invocation still
    // proves that no draw requires an intervening memory dependency.
    !launch.buffer_uses().iter().any(|u| u.scope.write)
        && launch
            .image_uses()
            .iter()
            .all(|u| u.attachment_only || !u.writes())
}

fn feedback(first: &Launch, next: &Launch) -> bool {
    next.image_uses().iter().any(|read| {
        !read.attachment_only
            && first.image_uses().iter().any(|target| {
                target.attachment_only
                    && target.writes()
                    && target.surface.0.handle == read.surface.0.handle
            })
    })
}

impl<'a> Regions<'a> {
    pub fn prepare(ctx: &Context, entries: &[Entry<'a>], enabled: bool) -> Result<Self, Error> {
        let mut out = Self::default();
        if !enabled {
            return Ok(out);
        }
        let mut at = 0;
        while at < entries.len() {
            let entry = entries[at];
            if entry.report_cut {
                at += 1;
                continue;
            }
            let Op::Launch(first) = entry.op else {
                at += 1;
                continue;
            };
            if first.draw().is_none() {
                at += 1;
                continue;
            }
            out.work[0] += 1;
            let Some(shape) = first.generated_shape() else {
                out.work[4] += 1;
                if let Some(reason) = first.generated_decline() {
                    let index = match reason {
                        "unsupported_args" => 0,
                        "dynamic_stride" => 1,
                        "vertex_bounds" => 2,
                        "index_bounds" => 3,
                        "duplicate_binding" => 4,
                        "resident_heap" => 5,
                        "push_bounds" => 6,
                        "primitive_restart" => 7,
                        "sparse_vertex_binding" => 8,
                        _ => unreachable!("generated eligibility reason"),
                    };
                    out.refusals[index] += 1;
                }
                at += 1;
                continue;
            };
            if !independent(first) || feedback(first, first) {
                out.work[7] += 1;
                at += 1;
                continue;
            }
            let mut launches = vec![first.as_ref()];
            let mut end = at + 1;
            while let Some(next) = entries.get(end) {
                if next.report_cut {
                    break;
                }
                let Op::Launch(launch) = next.op else {
                    break;
                };
                if !same_gate(entry.gate, next.gate) || !same_samples(first, launch) {
                    out.work[6] += 1;
                    break;
                }
                if !first.compatible_generated(launch) {
                    out.work[5] += 1;
                    break;
                }
                if !independent(launch) || feedback(first, launch) {
                    out.work[7] += 1;
                    break;
                }
                launches.push(launch.as_ref());
                end += 1;
            }
            if launches.len() < 2 {
                out.work[8] += 1;
                at += 1;
                continue;
            }
            out.work[0] += launches.len() as u64 - 1;
            let mut records = Vec::with_capacity(launches.len() * shape.stride() as usize);
            for launch in &launches {
                launch.append_generated(&mut records)?;
            }
            let count = u32::try_from(launches.len())
                .map_err(|_| Error::Invalid("generated region length"))?;
            let mut uses = Uses::default();
            let mut images = Vec::<ImageUse>::new();
            let mut indices = HashMap::new();
            for launch in &launches {
                for use_ in launch.buffer_uses() {
                    uses.add(&use_.span, use_.scope);
                }
                for use_ in launch.image_uses() {
                    let index = *indices.entry(use_.surface.0.handle).or_insert_with(|| {
                        let index = images.len();
                        images.push(ImageUse {
                            surface: use_.surface.clone(),
                            stages: vk::PipelineStageFlags2::empty(),
                            access: vk::AccessFlags2::empty(),
                            shader_read: true,
                            attachment_only: true,
                            guest_write: false,
                        });
                        index
                    });
                    let old = &mut images[index];
                    old.stages |= use_.stages;
                    old.access |= use_.access;
                    old.shader_read &= use_.shader_read;
                    old.attachment_only &= use_.attachment_only;
                    old.guest_write |= use_.guest_write;
                }
            }
            if let Some(gate) = entry.gate {
                let use_ = gate.read();
                uses.add(
                    &use_.span,
                    Scope::new(
                        vk::PipelineStageFlags2::COPY,
                        vk::AccessFlags2::TRANSFER_READ,
                        false,
                    ),
                );
            }
            let buffers = uses.finish();
            let Some(run) = Run::prepare(
                ctx,
                first.generated_pipeline(),
                shape,
                &records,
                count,
                |native| executable::matches_slot(native, first, entry.gate),
            )?
            else {
                out.work[4] += launches.len() as u64;
                at = end;
                continue;
            };
            out.work[1] += 1;
            out.work[2] += launches.len() as u64;
            out.work[3] += records.len() as u64;
            out.work[9] += 1;
            out.selected.insert(
                at,
                Region {
                    launches,
                    gate: entry.gate,
                    run,
                    buffers,
                    images,
                },
            );
            at = end;
        }
        Ok(out)
    }
}

impl<'a> Region<'a> {
    pub fn external_reads(&self, uses: &mut Uses) {
        if let Some(gate) = self.gate {
            uses.add(
                &gate.read().span,
                Scope::new(
                    vk::PipelineStageFlags2::COPY,
                    vk::AccessFlags2::TRANSFER_READ,
                    false,
                ),
            );
        }
    }

    pub fn has_predicate(&self) -> bool {
        self.gate.is_some()
    }

    pub fn len(&self) -> usize {
        self.launches.len()
    }

    pub fn before_outputs(
        &self,
        outputs: &super::outputs::Pending,
    ) -> Option<super::outputs::Cause> {
        self.launches
            .iter()
            .find_map(|launch| outputs.before_launch(launch, self.gate))
    }

    /// Admit every current operand once in the fresh predecessor command.
    /// The cached primary embeds no changing shader-buffer or sampled-image
    /// barrier operands; source ownership and the exact hazards remain here.
    pub fn admit(
        &self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        seen: &mut Hazards,
        images: &mut Images,
        rendering: &mut Rendering<'a>,
        published_reads: &mut u64,
        buffer_work: &mut [u64; 4],
    ) {
        rendering.end(
            ctx,
            cmd,
            Cut::Command(super::rendering::Command::IslandEntry),
        );
        let dependencies = seen.dependencies_iter(self.buffers.iter());
        synchronize_buffers(ctx, cmd, &dependencies, buffer_work);
        seen.record_iter(self.buffers.iter());
        let [published, scoped, removed] = images.launch(cmd, &self.images, false);
        *published_reads += published;
        rendering.work[2] += scoped;
        rendering.work[3] += removed;
        if let Some(gate) = self.gate {
            let source = &gate.read().span;
            self.run
                .copy_predicate(cmd, source.buffer.handle, source.offset);
        }
    }

    pub fn executable(&mut self, ctx: &Context) -> Result<executable::Body, Error> {
        executable::record(ctx, self)
    }

    pub fn account(&self, rendering: &mut Rendering<'a>) {
        let heap = self.launches[0].resident_heap_identity();
        for (index, launch) in self.launches.iter().enumerate() {
            rendering.accept(launch, DrawScope::from_continued(index != 0), heap);
        }
        rendering.finished_region();
    }
}
