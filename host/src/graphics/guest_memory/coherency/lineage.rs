//! Join selected parameter ranges and image views to their original accepted cut.
//! Only already-captured CPU bytes are checksummed. GPU contents stay device-owned.
use super::*;
use crate::graphics::guest_memory::{lineage as selected, texture::diagnostics as textures};
use input_trace::Origin;

const LIMIT: usize = 512;
#[derive(Clone)]
struct Mapping {
    pool: u64,
    caller: Range<u64>,
    cpu: u64,
    read: bool,
    write: bool,
}

#[derive(Default)]
pub(super) struct Plan {
    mappings: Vec<Mapping>,
    truncated: bool,
}
impl Plan {
    pub(super) fn map(&mut self, pool: u64, caller: Range<u64>, cpu: u64, read: bool, write: bool) {
        if !selected::enabled() {
            return;
        }
        if self.mappings.len() == 16_384 {
            self.truncated = true;
            return;
        }
        self.mappings.push(Mapping {
            pool,
            caller,
            cpu,
            read,
            write,
        });
    }
}

struct Part {
    watch: u64,
    pool: u64,
    range: Range<u64>,
    origin: Origin,
}
struct Image {
    trace: textures::TrackedImage,
    operation: usize,
    image: u64,
    region: nvn::TextureRegion,
    read: bool,
    write: bool,
    overwrite: bool,
}
#[derive(Default)]
pub(super) struct Rows {
    source: u64,
    shaders: Vec<[u8; 32]>,
    projections: Vec<selected::Projection>,
    parts: Vec<Part>,
    images: Vec<Image>,
    pub(super) materials: selected::MaterialImages,
    truncated: bool,
}
impl Rows {
    pub(super) fn observe(&mut self, plan: &Plan, program: &nvn::Program) {
        if !selected::enabled() && !textures::enabled() {
            return;
        }
        self.source = program.input_read_provenance().0;
        self.shaders = program.diagnostic_sources();
        self.project(plan);
        if textures::enabled() {
            for point in program.access_points() {
                for access in point.images.iter().flat_map(|effects| effects.accesses()) {
                    let Some(trace) = textures::tracked(access.surface.identity()) else {
                        continue;
                    };
                    if self.images.len() == LIMIT {
                        self.truncated = true;
                        break;
                    }
                    self.images.push(Image {
                        trace,
                        operation: point.index,
                        image: access.surface.identity(),
                        region: access.region.clone(),
                        read: access.read,
                        write: access.write,
                        overwrite: access.overwrite,
                    });
                }
            }
        }
    }

    pub(super) fn observe_condition(&mut self, plan: &Plan, body: &nvn::Program) {
        if selected::enabled() {
            self.source = body.input_read_provenance().0;
            self.shaders = body.diagnostic_sources();
            self.project(plan);
        }
    }

    fn project(&mut self, plan: &Plan) {
        let selected_program = self.shaders.iter().any(selected::selected);
        self.truncated |= plan.truncated;
        // A retained native plan can precede discovery of the selected binding.
        // Reproject diagnostic nominations against its original mapping rows.
        for row in &plan.mappings {
            for projection in
                selected::project(row.pool, row.caller.clone(), row.cpu, row.read, row.write)
            {
                if !projection.write && !selected_program {
                    continue;
                }
                if self.projections.len() == LIMIT {
                    self.truncated = true;
                    break;
                }
                self.projections.push(projection);
            }
        }
    }

    pub(super) fn origin(&mut self, pool: u64, range: &Range<u64>, origin: Origin) {
        for row in &self.projections {
            if row.pool != pool || !row.read {
                continue;
            }
            let l = row.cpu.start.max(range.start);
            let r = row.cpu.end.min(range.end);
            if l >= r {
                continue;
            }
            if self.parts.len() == LIMIT {
                self.truncated = true;
                break;
            }
            let mut origin = origin;
            match &mut origin {
                Origin::Copied { mapping, .. } | Origin::StampReuse { mapping, .. } => {
                    mapping.1 += l - range.start
                }
                _ => {}
            }
            self.parts.push(Part {
                watch: row.watch,
                pool,
                range: l..r,
                origin,
            });
        }
    }

    pub(super) fn payload(&self, pool: u64, start: u64, bytes: &[u8], stamp: Option<(u64, u64)>) {
        // Seed/import captures can precede this selected program's input cut.
        // They still read the same already-nominated canonical bytes normally.
        selected::payload(self.source, pool, start, bytes, stamp);
    }

    fn empty(&self) -> bool {
        self.projections.is_empty()
            && self.images.is_empty()
            && self.materials.len() == 0
            && !self.truncated
            && !self.materials.truncated()
    }
    fn emit(mut self, receipt: u64, gated: bool) -> bool {
        self.images.retain(|row| row.trace.claim_event(false));
        self.materials.retain_budget();
        if self.empty() {
            return false;
        }
        self.truncated |= self.materials.truncated();
        selected::emit(
            "accepted-program",
            format_args!(
                "batch={receipt} source={} gpu_gated={} projections={} authority_parts={} images={} material_images={} truncated={} shader_sources={:?}",
                self.source,
                u8::from(gated),
                self.projections.len(),
                self.parts.len(),
                self.images.len(),
                self.materials.len(),
                u8::from(self.truncated),
                self.shaders.iter().map(selected::hex).collect::<Vec<_>>(),
            ),
        );
        for row in self.projections {
            selected::emit(
                "accepted-access",
                format_args!(
                    "batch={receipt} source={} watch={} pool={} caller={:#x} cpu={:#x} bytes={} read={} may_write={} gpu_gated={}",
                    self.source,
                    row.watch,
                    row.pool,
                    row.caller,
                    row.cpu.start,
                    row.cpu.end - row.cpu.start,
                    u8::from(row.read),
                    u8::from(row.write),
                    u8::from(gated),
                ),
            );
        }
        for part in self.parts {
            let (kind, mapping, offset, topology, shared, native, canonical) = match part.origin {
                Origin::Copied {
                    mapping: (m, o, t, s),
                    stamp: (n, c),
                } => ("cpu-copy", m, o, t, s, n, c),
                Origin::StampReuse {
                    mapping: (m, o, t, s),
                    stamp: (n, c),
                } => ("cpu-reuse", m, o, t, s, n, c),
                Origin::CanonicalCopy => ("canonical-copy", 0, 0, 0, false, 0, 0),
                Origin::AcceptedRawGpu => ("accepted-gpu", 0, 0, 0, false, 0, 0),
                Origin::PendingGpu => ("pending-gpu", 0, 0, 0, false, 0, 0),
            };
            selected::emit(
                "authority",
                format_args!(
                    "batch={receipt} source={} watch={} pool={} cpu={:#x} bytes={} origin={kind} mapping={mapping:x} backing_offset={offset:#x} topology={topology} shared={} native_epoch={native} canonical_epoch={canonical}",
                    self.source,
                    part.watch,
                    part.pool,
                    part.range.start,
                    part.range.end - part.range.start,
                    u8::from(shared),
                ),
            );
        }
        self.materials.emit(receipt, self.source, gated);
        for image in self.images {
            let r = image.region;
            selected::emit(
                "accepted-image",
                format_args!(
                    "batch={receipt} source={} operation={} image={:x} level={} layer={} offset={:?} extent={:?} aspect={:#x} read={} may_write={} overwrite={} gpu_gated={}",
                    self.source,
                    image.operation,
                    image.image,
                    r.level,
                    r.layer,
                    r.offset,
                    r.extent,
                    r.aspects.as_raw(),
                    u8::from(image.read),
                    u8::from(image.write),
                    u8::from(image.overwrite),
                    u8::from(gated),
                ),
            );
        }
        true
    }
}

#[derive(Default)]
pub(super) struct Accepted {
    rows: Vec<(Rows, bool)>,
    truncated: bool,
}
impl Accepted {
    pub(super) fn admit(&mut self, rows: Rows, gated: bool) {
        if rows.empty() {
            return;
        }
        if self.rows.len() == LIMIT {
            self.truncated = true;
            return;
        }
        self.rows.push((rows, gated));
    }
    pub(super) fn emit(self, receipt: u64, device: &nvn::Device) {
        if self.truncated {
            selected::emit(
                "accepted-truncated",
                format_args!("batch={receipt} limit={LIMIT}"),
            );
        }
        let mut observed = false;
        for (rows, gated) in self.rows {
            observed |= rows.emit(receipt, gated);
        }
        if observed && let Some(progress) = device.work_progress()() {
            selected::emit(
                "accepted-batch",
                format_args!(
                    "batch={receipt} observed_complete={} completion=past-physical-observation",
                    progress.completed,
                ),
            );
        }
    }
}
