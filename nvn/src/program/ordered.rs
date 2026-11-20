use crate::{
    Device, Error, PhysicalSlice, Program, Surface, TextureAccess, allocation::Span, commands::Op,
    image_footprint::ImageFootprint, tiling,
};
use std::{collections::HashSet, ops::Range, sync::Arc};

/// Exact mapped bytes consumed by a native operation. Their actual device
/// allocation remains retained by the original program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicalAccess {
    pub address: u64,
    pub size: u64,
    pub read: bool,
    pub write: bool,
    pub overwrite: bool,
}

pub(crate) struct Positioned {
    pub index: usize,
    pub access: PhysicalAccess,
    allocation: u64,
}

pub(crate) fn note(
    out: &mut Vec<Positioned>,
    index: usize,
    span: &Span,
    read: bool,
    write: bool,
    overwrite: bool,
) {
    let address = span.buffer.address + span.offset;
    if let Some(last) = out.last_mut()
        && last.index == index
        && last.allocation == span.buffer.address
        && last.access.address + last.access.size == address
        && (last.access.read, last.access.write, last.access.overwrite) == (read, write, overwrite)
    {
        last.access.size += span.len;
        return;
    }
    out.push(Positioned {
        index,
        allocation: span.buffer.address,
        access: PhysicalAccess {
            address,
            size: span.len,
            read,
            write,
            overwrite,
        },
    });
}

pub struct AccessPoint {
    pub index: usize,
    pub physical: Vec<PhysicalAccess>,
    pub images: Vec<TextureAccess>,
    pub material: Option<Arc<[TextureAccess]>>,
}

/// Representation transfer inserted immediately before one sealed native op.
pub struct AliasTransfer<'a> {
    pub before: usize,
    pub image: &'a Surface,
    pub raw: &'a PhysicalSlice,
    pub region: &'a tiling::Region,
    pub mask: &'a [Range<u64>],
    pub to_raw: bool,
}

impl Device {
    pub fn interleave_aliases(
        &self,
        original: &Program,
        transfers: &[AliasTransfer<'_>],
    ) -> Result<Program, Error> {
        use std::sync::Arc;
        if transfers.is_empty() {
            return Ok(original.clone());
        }
        let program = &original.0;
        if !Arc::ptr_eq(self.context(), &program.ctx) {
            return Err(Error::WrongDevice);
        }
        if !program._bridges.is_empty()
            || transfers.last().unwrap().before >= program.source.ops.len()
            || transfers.windows(2).any(|w| w[0].before > w[1].before)
        {
            return Err(Error::Invalid("invalid native alias positions"));
        }
        program.validate(&self.maps)?;
        let mut parts = Vec::new();
        for group in transfers.chunk_by(|a, b| a.before == b.before) {
            let mut recording = self.begin_recording();
            self.record(&mut recording, |r| {
                for transfer in group {
                    if transfer.to_raw {
                        r.retile(
                            transfer.image,
                            transfer.raw,
                            transfer.region,
                            Some(transfer.mask),
                        )?;
                    } else {
                        r.detile(
                            transfer.raw,
                            transfer.image,
                            transfer.region,
                            Some(transfer.mask),
                        )?;
                    }
                }
                Ok(())
            })?;
            // The host bridge uses an owner-retained pool slice, not a fresh
            // logical alias. Never lose a mapped-origin witness here.
            if !recording.used.is_empty() {
                return Err(Error::Invalid("alias transfer needs a retained pool slice"));
            }
            parts.push((group[0].before, recording.ops));
        }
        super::Compiled::build(
            self.context(),
            program.source.clone(),
            parts,
            self.maps.revision,
            self.timestamps.as_ref(),
        )
    }
}

pub(super) fn interleaved<'a>(
    original: &'a [Op],
    parts: &'a [(usize, Vec<Op>)],
) -> impl Iterator<Item = &'a Op> {
    parts
        .iter()
        .scan(0, |start, (at, prefix)| {
            let preceding = &original[*start..*at];
            *start = *at;
            Some(preceding.iter().chain(prefix))
        })
        .flatten()
        .chain(&original[parts.last().map_or(0, |(index, _)| *index)..])
}

pub(super) fn collect(ops: &[Op], raw: Vec<Positioned>) -> (Vec<AccessPoint>, Vec<TextureAccess>) {
    let mut summary = ImageFootprint::default();
    let mut step = ImageFootprint::default();
    let mut seen_materials = HashSet::new();
    let mut points = Vec::new();
    let mut raw = raw.into_iter().peekable();
    for (index, op) in ops.iter().enumerate() {
        step.op(op);
        let images = step.take();
        let material = match op {
            Op::Launch(launch) => launch.material_accesses(),
            _ => None,
        };
        let mut physical = Vec::new();
        while raw.peek().is_some_and(|p| p.index == index) {
            physical.push(raw.next().unwrap().access);
        }
        if physical.is_empty() && images.is_empty() && material.is_none() {
            continue;
        }
        // Bound uses never overwrite. After their first occurrence the
        // aggregate read/write bits can only already be set or masked by an
        // earlier overwrite. The per-operation use remains on every point.
        if let Some(group) = material.filter(|g| seen_materials.insert(g.as_ptr())) {
            for access in group.iter() {
                summary.add(
                    &access.surface,
                    access.region,
                    access.read,
                    access.write,
                    false,
                );
            }
        }
        for access in &images {
            summary.add(
                &access.surface,
                access.region,
                access.read,
                access.write,
                access.overwrite,
            );
        }
        points.push(AccessPoint {
            index,
            physical,
            images,
            material: material.cloned(),
        });
    }
    debug_assert!(raw.next().is_none(), "footprint has no consuming operation");
    (points, summary.finish())
}
