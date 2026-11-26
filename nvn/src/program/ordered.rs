use super::fusion::{Fragment, Linked};
mod retention;
use crate::{
    DescriptorMaterial, Device, Error, MaterialBinding, PhysicalAccesses, PhysicalSlice, Program,
    Surface, TextureAccess, TextureEffects, allocation::Span, commands::Op,
    image_footprint::ImageFootprint, tiling,
};
use retention::Retention;
use std::{
    collections::{HashSet, VecDeque},
    ops::Range,
    sync::{Arc, Mutex, OnceLock},
};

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
    pub(super) origin: Option<Arc<crate::allocation::GuestOrigin>>,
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
        origin: span.buffer.guest_origin.get().cloned(),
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
    pub physical: PhysicalAccesses,
    pub images: Option<Arc<TextureEffects>>,
    pub materials: [Option<DescriptorMaterial>; 8],
    pub qualifiers: Vec<Arc<dyn crate::TextureQualifier>>,
}

/// The original condition precedes every operation in its body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AliasPosition {
    Condition,
    Operation(usize),
}

/// Representation transfer inserted immediately before its consumer.
pub struct AliasTransfer<'a> {
    pub before: AliasPosition,
    pub image: &'a Surface,
    pub raw: &'a PhysicalSlice,
    pub region: &'a tiling::Region,
    pub mask: &'a [Range<u64>],
    pub to_raw: bool,
    pub replica: Option<&'a crate::ImageReplica>,
}

#[derive(Clone)]
pub struct LaunchMaterials {
    pub at: usize,
    pub bindings: Vec<MaterialBinding>,
}

/// A conditional invocation already owns its admitted native replacements.
pub enum LaunchSelection<'a> {
    Materials(&'a [LaunchMaterials]),
    Conditional(crate::RenderCondition),
}

/// A logical program retains its recent exact physical selections after GPU
/// retirement. In-flight submissions keep independent owners across eviction.
#[derive(Default)]
pub(super) struct Encodings(Mutex<VecDeque<Selection>>);

#[derive(PartialEq, Eq)]
pub(super) struct Key {
    materials: Vec<usize>,
    report_cuts: Box<[super::observation::ReportSelection]>,
}

impl Key {
    pub(super) fn owned_bytes(&self) -> usize {
        self.materials.capacity() * size_of::<usize>() + size_of_val(&*self.report_cuts)
    }
}

struct Selection {
    key: Key,
    program: Program,
    retention: Retention,
}

impl Encodings {
    fn key(
        launches: &[LaunchMaterials],
        report_cuts: Box<[super::observation::ReportSelection]>,
    ) -> Key {
        let materials = launches
            .iter()
            .flat_map(|launch| {
                launch
                    .bindings
                    .iter()
                    .map(|b| b.resolved.identity())
                    .chain(std::iter::once(0))
            })
            .collect();
        Key {
            materials,
            report_cuts,
        }
    }

    fn lookup(&self, key: &Key) -> Result<Option<Program>, Error> {
        let mut variants = self
            .0
            .lock()
            .map_err(|_| Error::Invalid("ordered encoding cache poisoned"))?;
        let Some(index) = variants.iter().position(|selected| &selected.key == key) else {
            return Ok(None);
        };
        let selected = variants.remove(index).unwrap();
        let program = selected.program.clone();
        variants.push_back(selected);
        Ok(Some(program))
    }

    pub(super) fn insert(&self, key: Key, program: &Program) -> Result<(), Error> {
        const RECENT_SELECTIONS: usize = 8;
        let retired = {
            let mut variants = self
                .0
                .lock()
                .map_err(|_| Error::Invalid("ordered encoding cache poisoned"))?;
            let prior =
                if let Some(index) = variants.iter().position(|selected| selected.key == key) {
                    variants.remove(index)
                } else if variants.len() == RECENT_SELECTIONS {
                    variants.pop_front()
                } else {
                    None
                };
            let (retention, retired) = if let Some(prior) = prior {
                // Every variant has the same logical source command count.
                (prior.retention, Some(prior.program))
            } else if let Some(retention) = Retention::take(program) {
                (retention, None)
            } else {
                return Ok(());
            };
            variants.push_back(Selection {
                key,
                program: program.clone(),
                retention,
            });
            retired
        };
        // Releasing a retired physical recording can reset its command slot.
        // Do that outside the logical selection cache's lock.
        drop(retired);
        Ok(())
    }
}

impl Device {
    /// Link operation-local material receipts and alias bridges without
    /// recording a physical buffer on a miss.
    pub(super) fn link_ordered(
        &self,
        original: &Program,
        transfers: &[AliasTransfer<'_>],
        selection: LaunchSelection<'_>,
        report_demands: &[PhysicalSlice],
    ) -> Result<Linked, Error> {
        let program = &original.0;
        if !Arc::ptr_eq(self.context(), &program.ctx) {
            return Err(Error::WrongDevice);
        }
        if !program._bridges.is_empty()
            || !program._launches.is_empty()
            || program.gate.is_some()
            || !program.tail.is_empty()
            || transfers.first().is_some_and(|t| {
                t.before == AliasPosition::Condition
                    && !matches!(selection, LaunchSelection::Conditional(_))
            })
            || transfers
                .last()
                .is_some_and(|t| t.before >= AliasPosition::Operation(program.source.ops.len()))
            || transfers.windows(2).any(|w| w[0].before > w[1].before)
            || matches!(&selection, LaunchSelection::Materials(choices) if !program.source.metadata()
                .late_launches.iter().copied().eq(choices.iter().map(|choice| choice.at)))
        {
            return Err(Error::Invalid("invalid native alias positions"));
        }
        program.validate(&self.maps)?;
        let report_cuts = super::observation::report_nominations(program, report_demands);
        let (launches, gate, key) = match selection {
            LaunchSelection::Conditional(condition) => {
                if !Arc::ptr_eq(program, &condition.draw.original.0) {
                    return Err(Error::Invalid("render condition changed original body"));
                }
                if self.mapping_revision() != condition.revision
                    && condition
                        .binding
                        .reads()
                        .any(|slice| !slice.mappings_current())
                {
                    return Err(Error::StaleMapping);
                }
                (condition.draw.launches, Some(condition.binding), None)
            }
            LaunchSelection::Materials(choices) => {
                let key = if transfers.is_empty()
                    && !program.source.metadata().has_scene
                    && let super::Product::Linking(cache) = &program.product
                {
                    let key = Encodings::key(choices, report_cuts.clone());
                    if let Some(bound) = cache.lookup(&key)? {
                        return Ok(Linked::Cached(bound));
                    }
                    Some(key)
                } else {
                    None
                };
                let launches = choices
                    .iter()
                    .map(|choice| {
                        let Op::Launch(launch) = &program.source.ops[choice.at] else {
                            return Err(Error::Invalid("ordered material is not a launch"));
                        };
                        launch.bind_materials(&choice.bindings).map(Op::Launch)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                (launches, None, key)
            }
        };
        let mut parts = Vec::new();
        for group in transfers.chunk_by(|a, b| a.before == b.before) {
            if group.iter().all(|transfer| transfer.replica.is_some()) {
                // The selected image replica is already a checked native
                // operation. It needs no Recorder or temporary footprint.
                let ops = group
                    .iter()
                    .map(|transfer| transfer.replica.unwrap().operation(self.context()))
                    .collect::<Result<Vec<_>, _>>()?;
                parts.push((group[0].before, ops));
                continue;
            }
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
        Ok(Linked::New(
            Fragment {
                source: program.source.clone(),
                bridges: parts,
                launches,
                gate,
                report_cuts,
            },
            key,
        ))
    }
}

pub(super) fn interleaved_positions<'a>(
    source: &'a super::Source,
    parts: &'a [(crate::AliasPosition, Vec<Op>)],
    replacements: &'a [Op],
) -> impl Iterator<Item = (&'a Op, bool, usize)> {
    let mut parts = parts.iter().peekable();
    let mut replacements = source
        .metadata()
        .late_launches
        .iter()
        .copied()
        .zip(replacements)
        .peekable();
    source
        .ops
        .iter()
        .enumerate()
        .flat_map(move |(index, original)| {
            let prefix = parts
                .next_if(|(at, _)| *at == AliasPosition::Operation(index))
                .map_or(&[][..], |(_, ops)| ops.as_slice());
            let op = replacements
                .next_if(|(at, _)| *at == index)
                .map_or(original, |(_, op)| op);
            // Bridges preserve representations before the original action.
            // They must run even when a guest condition skips that action.
            prefix
                .iter()
                .map(move |op| (op, false, index))
                .chain(std::iter::once((op, true, index)))
        })
}

#[derive(Default)]
pub(super) struct Publication {
    pub raw_writers: crate::hazards::Ranges,
    pub timestamps: Vec<usize>,
    pub report_outputs: OnceLock<super::observation::ReportOutputs>,
    pub local: Vec<Surface>,
    pub materials: Vec<Arc<[Surface]>>,
    pub import_materials: Vec<Arc<[Surface]>>,
    pub writes: Vec<TextureAccess>,
}

pub(super) fn collect(
    ops: &[Op],
    raw: &Arc<super::accesses::Rows>,
) -> (Vec<AccessPoint>, Publication, Vec<usize>, bool) {
    let mut publication = Publication::default();
    let mut writes = ImageFootprint::default();
    let mut local = HashSet::new();
    let mut step = ImageFootprint::default();
    let mut seen_materials = HashSet::new();
    let mut seen_imports = HashSet::new();
    let mut points = Vec::new();
    let mut late_launches = Vec::new();
    let mut has_scene = false;
    let mut cursor = 0;
    let mut operation_views = 0;
    for (index, op) in ops.iter().enumerate() {
        has_scene |= matches!(op, Op::Scene(_));
        if matches!(op, Op::Timestamp(_)) {
            publication.timestamps.push(index);
        }
        let images = if let Op::Launch(launch) = op {
            let product = launch.local_accesses();
            (!product.accesses().is_empty()).then(|| product.clone())
        } else {
            step.op(op);
            let rows = step.take();
            (!rows.is_empty()).then(|| Arc::new(TextureEffects::new(rows)))
        };
        let materials = match op {
            Op::Launch(launch) => {
                let late = launch.needs_materials();
                if late {
                    late_launches.push(index);
                }
                (late
                    || launch
                        .materials()
                        .iter()
                        .flatten()
                        .any(|m| m.texture_accesses().len() != 0))
                .then(|| launch.materials())
            }
            _ => None,
        };
        let begin = cursor;
        while raw.get(cursor).is_some_and(|row| row.index == index) {
            cursor += 1;
        }
        let physical = match op {
            Op::Launch(launch) => {
                debug_assert_eq!(begin, cursor);
                launch.physical_accesses()
            }
            _ => PhysicalAccesses::view(raw, begin..cursor),
        };
        for access in physical.iter().filter(|access| access.write) {
            publication
                .raw_writers
                .insert(access.address, access.address + access.size);
        }
        operation_views += usize::from(begin != cursor);
        if physical.is_empty() && images.is_none() && materials.is_none() {
            continue;
        }
        // Publication needs membership at surface granularity and geometry
        // only for writes. Alias planning still gets *every* use at its op.
        for group in materials
            .into_iter()
            .flat_map(|groups| groups.iter().flatten())
            .filter(|g| seen_materials.insert(g.identity()))
        {
            for surfaces in group.import_surfaces() {
                let key = Arc::as_ptr(surfaces).cast::<Surface>();
                if !surfaces.is_empty() && seen_imports.insert(key) {
                    publication.import_materials.push(surfaces.clone());
                }
            }
            for surfaces in group
                .mandatory_surfaces()
                .filter(|surfaces| !surfaces.is_empty())
            {
                publication.materials.push(surfaces.clone());
            }
            for access in group.texture_writes() {
                writes.add(&access.surface, access.region, false, true, false);
            }
        }
        for access in images.iter().flat_map(|effects| effects.accesses()) {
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
                Op::Launch(launch) => launch.qualifiers().to_vec(),
                _ => Vec::new(),
            },
        });
    }
    debug_assert_eq!(cursor, raw.len(), "footprint has no consuming operation");
    raw.sealed(operation_views);
    publication.writes = writes.finish();
    (points, publication, late_launches, has_scene)
}
