use crate::{
    DescriptorMaterial, Device, Error, PhysicalSlice, Program, Surface, TextureAccess,
    allocation::Span, commands::Op, image_footprint::ImageFootprint, tiling,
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
    pub materials: Arc<[DescriptorMaterial]>,
    pub qualifiers: Arc<[Arc<dyn crate::TextureQualifier>]>,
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
                    r.insert_alias(transfer)?;
                }
                Ok(())
            })?;
            debug_assert!(recording.used.is_empty() && recording.physical.is_empty());
            parts.push((group[0].before, recording.ops));
        }
        if transfers.len() >= 128 && std::env::var_os("ZELDA_NVN_PREFLIGHT_ALIASES").is_some() {
            let recorded: usize = parts.iter().map(|(_, ops)| ops.len()).sum();
            eprintln!(
                "nvn.alias_recording regions={} transfer_groups={recorded}",
                transfers.len()
            );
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

#[derive(Default)]
pub(super) struct Publication {
    pub local: Vec<Surface>,
    pub materials: Vec<Arc<[Surface]>>,
    pub writes: Vec<TextureAccess>,
}

pub(super) fn collect(ops: &[Op], raw: Vec<Positioned>) -> (Vec<AccessPoint>, Publication) {
    let mut publication = Publication::default();
    let mut writes = ImageFootprint::default();
    let mut local = HashSet::new();
    let mut step = ImageFootprint::default();
    let mut seen_materials = HashSet::new();
    let mut points = Vec::new();
    let mut raw = raw.into_iter().peekable();
    let empty_qualifiers = Arc::default();
    for (index, op) in ops.iter().enumerate() {
        step.op(op);
        let images = step.take();
        let materials = match op {
            Op::Launch(launch)
                if launch
                    .materials()
                    .iter()
                    .any(|m| !m.texture_accesses().is_empty()) =>
            {
                Some(launch.materials())
            }
            _ => None,
        };
        let mut physical = Vec::new();
        while raw.peek().is_some_and(|p| p.index == index) {
            physical.push(raw.next().unwrap().access);
        }
        if physical.is_empty() && images.is_empty() && materials.is_none() {
            continue;
        }
        // Publication needs membership at surface granularity and geometry
        // only for writes. Alias planning still gets *every* use at its op.
        for group in materials
            .into_iter()
            .flat_map(|groups| groups.iter())
            .filter(|g| !g.texture_accesses().is_empty() && seen_materials.insert(g.identity()))
        {
            publication.materials.push(group.surfaces().clone());
            for access in group.texture_writes() {
                writes.add(&access.surface, access.region, false, true, false);
            }
        }
        for access in &images {
            if local.insert(access.surface.identity()) {
                publication.local.push(access.surface.clone());
            }
            if access.write {
                writes.add(
                    &access.surface,
                    access.region,
                    false,
                    true,
                    access.overwrite,
                );
            }
        }
        points.push(AccessPoint {
            index,
            physical,
            images,
            materials: materials.cloned().unwrap_or_default(),
            qualifiers: match op {
                Op::Launch(launch) => launch.qualifiers().clone(),
                _ => Arc::clone(&empty_qualifiers),
            },
        });
    }
    debug_assert!(raw.next().is_none(), "footprint has no consuming operation");
    publication.writes = writes.finish();
    (points, publication)
}
