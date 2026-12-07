use super::{
    encodings::Encodings,
    fusion::{CacheKey, DeferredLink, Fragment, Linked, PreparedLink},
};
use crate::{
    DescriptorMaterial, Device, Error, MaterialBinding, PhysicalAccesses, PhysicalSlice, Program,
    Surface, TextureAccess, TextureEffectRows, TextureEffects, allocation::Span, commands::Op,
    image_footprint::ImageFootprint, tiling,
};
use platform::fast_hash::FastHashSet;
use std::{
    ops::Range,
    sync::{Arc, OnceLock},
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

#[derive(Clone)]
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
    // A launch already owns every access operand here. Only standalone
    // commands need a separately accumulated image effect.
    pub physical: PhysicalAccesses,
    step_images: Option<Arc<TextureEffects>>,
    has_materials: bool,
}

impl AccessPoint {
    pub fn images(&self) -> Option<TextureEffectRows<'_>> {
        match self.physical.launch_owner() {
            Some(launch) => launch.local_accesses(),
            None => self.step_images.as_ref().map(TextureEffectRows::from),
        }
    }

    pub fn materials(&self) -> &[Option<DescriptorMaterial>] {
        match self.physical.launch_owner() {
            Some(launch) if self.has_materials => launch.materials(),
            _ => &[],
        }
    }

    pub fn qualifiers(&self) -> &[Arc<dyn crate::TextureQualifier>] {
        match self.physical.launch_owner() {
            Some(launch) => launch.qualifiers(),
            None => &[],
        }
    }
}

/// Representation transfer inserted immediately before one sealed native op.
pub struct AliasTransfer<'a> {
    pub before: usize,
    pub image: &'a Surface,
    pub raw: &'a PhysicalSlice,
    pub region: &'a tiling::Region,
    pub mask: &'a [Range<u64>],
    pub repair: Option<&'a tiling::DepthRepair>,
    pub to_raw: bool,
    pub replica: Option<&'a crate::ImageReplica>,
}

#[derive(Clone)]
pub struct LaunchMaterials {
    pub at: usize,
    pub bindings: Vec<MaterialBinding>,
}

impl Device {
    /// Link operation-local material receipts and alias bridges without
    /// recording a physical buffer on a miss.
    pub(super) fn link_ordered(
        &self,
        original: &Program,
        transfers: &[AliasTransfer<'_>],
        launches: &[LaunchMaterials],
        report_demands: &[PhysicalSlice],
    ) -> Result<Linked, Error> {
        let program = &original.0;
        if !Arc::ptr_eq(self.context(), &program.ctx) {
            return Err(Error::WrongDevice);
        }
        if !program._bridges.is_empty()
            || !program.tail.is_empty()
            || transfers
                .last()
                .is_some_and(|t| t.before >= program.source.ops.len())
            || transfers.windows(2).any(|w| w[0].before > w[1].before)
            || if program.owns_predicate_selection() {
                !launches.is_empty()
            } else {
                !program._launches.is_empty()
                    || !program
                        .source
                        .metadata()
                        .late_launches
                        .iter()
                        .copied()
                        .eq(launches.iter().map(|l| l.at))
            }
        {
            return Err(Error::Invalid("invalid native alias positions"));
        }
        program.validate(&self.maps)?;
        let report_cuts = super::observation::report_nominations(program, report_demands);
        let key = if transfers.is_empty()
            && !program.source.metadata().has_scene
            && let super::Product::Linking(Some(cache)) = &program.product
        {
            let key = Encodings::key(launches, report_cuts.clone());
            if cache.is_populated()
                && let Some(bound) = cache.lookup(&key)?
            {
                return Ok(Linked::Cached(bound));
            }
            Some(key)
        } else {
            None
        };
        self.link_variant(program, transfers, launches, report_cuts)
            .map(|fragment| Linked::New(fragment, key))
    }

    /// Validate positions, mapping cut and encoding cache synchronously, then
    /// defer `Launch::bind_materials` + `r.insert_alias` onto `RecordingPool`.
    pub(super) fn prepare_link_ordered(
        &self,
        original: &Program,
        transfers: Vec<tiling::OwnedAliasTransfer>,
        launches: Vec<LaunchMaterials>,
        report_demands: &[PhysicalSlice],
    ) -> Result<PreparedLink, Error> {
        let program = &original.0;
        if !Arc::ptr_eq(self.context(), &program.ctx) {
            return Err(Error::WrongDevice);
        }
        if !program._bridges.is_empty()
            || !program.tail.is_empty()
            || transfers
                .last()
                .is_some_and(|t| t.before >= program.source.ops.len())
            || transfers.windows(2).any(|w| w[0].before > w[1].before)
            || if program.owns_predicate_selection() {
                !launches.is_empty()
            } else {
                !program._launches.is_empty()
                    || !program
                        .source
                        .metadata()
                        .late_launches
                        .iter()
                        .copied()
                        .eq(launches.iter().map(|l| l.at))
            }
        {
            return Err(Error::Invalid("invalid native alias positions"));
        }
        program.validate(&self.maps)?;
        let report_cuts = super::observation::report_nominations(program, report_demands);
        let key = if transfers.is_empty()
            && !program.source.metadata().has_scene
            && let super::Product::Linking(Some(cache)) = &program.product
        {
            if cache.is_populated() {
                let key = Encodings::key(&launches, report_cuts.clone());
                if let Some(bound) = cache.lookup(&key)? {
                    return Ok(PreparedLink::Cached(bound));
                }
                Some(CacheKey::Ready(key))
            } else {
                Some(CacheKey::Deferred)
            }
        } else {
            None
        };
        Ok(PreparedLink::Deferred(
            DeferredLink {
                program: original.clone(),
                transfers,
                launches,
                report_cuts,
            },
            key,
        ))
    }

    fn link_variant(
        &self,
        program: &super::Compiled,
        transfers: &[AliasTransfer<'_>],
        launches: &[LaunchMaterials],
        report_cuts: Box<[super::observation::ReportSelection]>,
    ) -> Result<Fragment, Error> {
        link_variant_with_shared(
            &self.preparation.0,
            program,
            transfers,
            launches,
            report_cuts,
        )
    }
}

pub(super) fn link_variant_shared(
    prep: &crate::preparation::Shared,
    deferred: DeferredLink,
) -> Result<Fragment, Error> {
    let transfers: Vec<AliasTransfer<'_>> = deferred
        .transfers
        .iter()
        .map(tiling::OwnedAliasTransfer::as_transfer)
        .collect();
    link_variant_with_shared(
        prep,
        &deferred.program.0,
        &transfers,
        &deferred.launches,
        deferred.report_cuts,
    )
}

fn link_variant_with_shared(
    prep: &crate::preparation::Shared,
    program: &super::Compiled,
    transfers: &[AliasTransfer<'_>],
    launches: &[LaunchMaterials],
    report_cuts: Box<[super::observation::ReportSelection]>,
) -> Result<Fragment, Error> {
    let replacements = if program.owns_predicate_selection() {
        // An all-Run batch still owns its operation-local material
        // selections. Condition presence is not the binding witness.
        program._launches.lend_gate()?
    } else {
        let bound = launches
            .iter()
            .map(|choice| {
                let Op::Launch(launch) = &program.source.ops[choice.at] else {
                    return Err(Error::Invalid("ordered material is not a launch"));
                };
                launch.bind_materials(&choice.bindings).map(Op::Launch)
            })
            .collect::<Result<Vec<_>, _>>()?;
        super::LaunchOps::Ordered(bound)
    };
    let mut parts = Vec::new();
    for group in transfers.chunk_by(|a, b| a.before == b.before) {
        if group.iter().all(|transfer| transfer.replica.is_some()) {
            // The selected image replica is already a checked native
            // operation. It needs no Recorder or temporary footprint.
            let ops = group
                .iter()
                .map(|transfer| transfer.replica.unwrap().operation(&prep.ctx))
                .collect::<Result<Vec<_>, _>>()?;
            parts.push((group[0].before, ops));
            continue;
        }
        let mut timestamp_count = 0u32;
        let mut used = platform::fast_hash::FastHashMap::default();
        let mut recent_mappings = crate::commands::RecentMappings::default();
        let mut ops = Vec::new();
        let mut pending = Vec::new();
        let mut footprint = crate::footprint::Footprint::default();
        let mut physical = Vec::new();
        let mut prepared_uploads = Vec::new();
        let mut upload_ids = FastHashSet::default();
        let mut r = crate::Recorder {
            timestamp_ready: prep.clock.get().is_some(),
            timestamp_count: &mut timestamp_count,
            tiling: &prep.tiling,
            astc: &prep.astc,
            uploads: &prep.uploads,
            ctx: &prep.ctx,
            maps: None,
            used: &mut used,
            recent_mappings: &mut recent_mappings,
            ops: &mut ops,
            pending: &mut pending,
            footprint: &mut footprint,
            physical: &mut physical,
            prepared_uploads: &mut prepared_uploads,
            upload_ids: &mut upload_ids,
            detached: None,
        };
        for transfer in group {
            r.insert_alias(transfer, tiling::AliasFootprint::ORDERED_ALIAS_PLAN)?;
        }
        debug_assert!(used.is_empty() && physical.is_empty());
        parts.push((group[0].before, ops));
    }
    Ok(Fragment {
        source: program.source.clone(),
        bridges: parts,
        launches: replacements,
        gate: program.gate.clone(),
        report_cuts,
    })
}

pub(super) fn interleaved_positions<'a>(
    source: &'a super::Source,
    parts: &'a [(usize, Vec<Op>)],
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
                .next_if(|(at, _)| *at == index)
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
    pub import_materials: Vec<crate::descriptor::SurfaceSlice>,
    pub writes: Vec<TextureAccess>,
}

pub(super) fn collect(
    ops: &[Op],
    raw: &Arc<super::accesses::Rows>,
) -> (Vec<AccessPoint>, Publication, Vec<usize>, bool) {
    #[inline]
    fn insert_small<T: Copy + Eq + std::hash::Hash, const N: usize>(
        inline: &mut smallvec::SmallVec<[T; N]>,
        overflow: &mut Option<FastHashSet<T>>,
        value: T,
    ) -> bool {
        if let Some(set) = overflow {
            return set.insert(value);
        }
        if inline.contains(&value) {
            return false;
        }
        if inline.len() < N {
            inline.push(value);
        } else {
            let mut set = FastHashSet::with_capacity_and_hasher(N * 2, Default::default());
            for &existing in inline.iter() {
                set.insert(existing);
            }
            set.insert(value);
            *overflow = Some(set);
        }
        true
    }

    let mut publication = Publication::default();
    let mut writes = ImageFootprint::default();
    let mut local_inline = smallvec::SmallVec::<[u64; 16]>::new();
    let mut local_overflow = None;
    let mut step = ImageFootprint::default();
    let mut seen_materials_inline = smallvec::SmallVec::<[usize; 16]>::new();
    let mut seen_materials_overflow = None;
    let mut seen_imports_inline = smallvec::SmallVec::<[(usize, usize); 8]>::new();
    let mut seen_imports_overflow = None;
    let mut points = Vec::with_capacity(ops.len());
    let mut late_launches = Vec::new();
    let mut has_scene = false;
    let mut cursor = 0;
    for (index, op) in ops.iter().enumerate() {
        has_scene |= matches!(op, Op::Scene(_));
        if matches!(op, Op::Timestamp(_)) {
            publication.timestamps.push(index);
        }
        let step_images = if !matches!(op, Op::Launch(_)) {
            step.op(op);
            let rows = step.take();
            (!rows.is_empty()).then(|| Arc::new(TextureEffects::new(rows)))
        } else {
            None
        };
        let has_materials = match op {
            Op::Launch(launch) => {
                if launch.needs_materials() {
                    late_launches.push(index);
                }
                launch.has_materials()
            }
            _ => false,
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
        for access in physical.potential_writers() {
            publication
                .raw_writers
                .insert(access.address, access.address + access.size);
        }
        let point = AccessPoint {
            index,
            physical,
            step_images,
            has_materials,
        };
        let images = point.images();
        if point.physical.is_empty() && images.is_none() && !has_materials {
            continue;
        }
        // Publication needs membership at surface granularity and geometry
        // only for writes. Alias planning still gets *every* use at its op.
        for group in point.materials().iter().flatten().filter(|g| {
            insert_small(
                &mut seen_materials_inline,
                &mut seen_materials_overflow,
                g.identity(),
            )
        }) {
            for surfaces in group.import_surfaces() {
                if !surfaces.is_empty()
                    && insert_small(
                        &mut seen_imports_inline,
                        &mut seen_imports_overflow,
                        surfaces.dedup_key(),
                    )
                {
                    publication.import_materials.push(surfaces);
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
        for access in images.into_iter().flat_map(|effects| effects.iter()) {
            if insert_small(
                &mut local_inline,
                &mut local_overflow,
                access.surface.identity(),
            ) {
                publication.local.push(access.surface.clone());
            }
            if access.write {
                writes.add(access.surface, access.region, false, true, access.overwrite);
            }
        }
        points.push(point);
    }
    debug_assert_eq!(cursor, raw.len(), "footprint has no consuming operation");
    publication.writes = writes.finish();
    (points, publication, late_launches, has_scene)
}
