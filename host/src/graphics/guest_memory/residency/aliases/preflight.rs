//! Stop a diagnostic run before constructing or submitting an oversized alias batch.
use super::*;
use std::{collections::HashSet, sync::LazyLock};

static ENABLED: LazyLock<bool> =
    LazyLock::new(|| std::env::var_os("ZELDA_NVN_PREFLIGHT_ALIASES").is_some());

#[derive(Default)]
pub(super) struct Audit {
    pub source_visits: [u64; 4],
    transfers: usize,
    dispatch: u64,
    owned: u64,
    spans: usize,
    max_spans: usize,
    mask_entries: usize,
    chunks: usize,
    old_operand_ranges: usize,
    directions: [usize; 2],
    partial: usize,
    surfaces: HashSet<u64>,
    geometries: HashSet<usize>,
}

impl Audit {
    pub fn begin() -> Option<Self> {
        ENABLED.then(Self::default)
    }

    pub fn inspect(
        &mut self,
        at: usize,
        batch: &[nvn::Program],
        points: usize,
        transfers: &[Bridge],
    ) -> Result<(), BootFault> {
        let mut encoded_partial_or_reverse = false;
        let previous_spans = self.spans;
        for b in transfers {
            if b.replica.is_some() {
                continue;
            }
            let shape = b.image.geometry.region.as_ref().map_err(fault)?;
            let (bytes, chunks, format, partial) = shape.dispatch_shape(&b.mask);
            self.chunks += chunks;
            if partial {
                self.mask_entries += b.mask.len();
            }
            let base = b.image.geometry.backing.address();
            self.old_operand_ranges += usize::from(!b.mask.is_empty())
                + b.mask
                    .windows(2)
                    .filter(|w| (base + w[0].end).next_multiple_of(4) < ((base + w[1].start) & !3))
                    .count();
            self.transfers += 1;
            self.dispatch += bytes;
            self.owned += b.mask.iter().map(|r| r.end - r.start).sum::<u64>();
            self.spans += b.mask.len();
            self.max_spans = self.max_spans.max(b.mask.len());
            self.directions[usize::from(b.to_raw)] += 1;
            self.partial += usize::from(partial);
            self.surfaces.insert(b.image.surface.identity());
            self.geometries
                .insert(Arc::as_ptr(&b.image.geometry) as usize);
            use nvn::abi::Format as F;
            encoded_partial_or_reverse |= (b.to_raw || partial)
                && (F::ASTC_4X4_UNORM_BLOCK.as_raw()..=F::ASTC_12X12_SRGB_BLOCK.as_raw())
                    .contains(&format.as_raw());
        }
        let stop = self.dispatch.saturating_sub(self.owned) > 128 << 20
            || self.dispatch > 512 << 20
            || self.mask_entries > 32768
            || self.chunks.saturating_mul(2) > 32768
            || self.partial > 256
            || encoded_partial_or_reverse;
        if stop || self.spans > 32768 && previous_spans <= 32768 {
            eprintln!(
                "nvn.alias_lowering old_raw_barriers={} ungrouped_raw_barrier_bound={} mask_entries={} conversion_chunks={}",
                2 * self.old_operand_ranges,
                2 * self.transfers,
                self.mask_entries,
                self.chunks
            );
            let programs = batch.len();
            let mut mix = BTreeMap::<String, usize>::new();
            let mut ids = HashSet::new();
            let mut material_rows = 0;
            let mut material_writes = 0;
            for p in batch {
                *mix.entry(p.diagnostic_label()).or_default() += 1;
                ids.insert(p.lifetime_key().0);
                let mut seen = HashSet::new();
                for g in p
                    .access_points()
                    .iter()
                    .flat_map(|a| a.materials.iter().flatten())
                    .filter(|g| seen.insert(g.identity()))
                {
                    material_rows += g.texture_accesses().len();
                    material_writes += g.texture_writes().len();
                }
            }
            eprintln!(
                "nvn.publication_summary material_rows={material_rows} material_writer_rows={material_writes}"
            );
            let mut mix: Vec<_> = mix.into_iter().collect();
            mix.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
            eprintln!(
                "nvn.alias_batch unique={} native_commands={} top_shapes={:?}",
                ids.len(),
                batch
                    .iter()
                    .map(nvn::Program::native_commands)
                    .sum::<usize>(),
                &mix[..mix.len().min(12)]
            );
            eprintln!(
                "nvn.alias_preflight program={at}/{programs} points={points} bridges={} directions_image_raw={:?} partial={} surfaces={} geometries={} dispatch_bytes={} mask_bytes={} spans={} max_spans={} encoded_partial_or_reverse={encoded_partial_or_reverse} stop={stop}",
                self.transfers,
                self.directions,
                self.partial,
                self.surfaces.len(),
                self.geometries.len(),
                self.dispatch,
                self.owned,
                self.spans,
                self.max_spans
            );
        }
        if stop {
            self.explain(&batch[at], transfers);
            return Err(fault(
                "diagnostic alias preflight stopped before device recording and queue submission",
            ));
        }
        Ok(())
    }

    fn explain(&self, program: &nvn::Program, bridges: &[Bridge]) {
        let mut by_operation: Vec<_> = bridges
            .chunk_by(|a, b| a.index == b.index)
            .map(|group| {
                let exact: u64 = group.iter().map(Bridge::bytes).sum();
                (exact, group)
            })
            .collect();
        by_operation.sort_unstable_by_key(|(bytes, _)| std::cmp::Reverse(*bytes));
        eprintln!(
            "nvn.alias_origins image_acquisition_visited_bytes_cpu_raw_exclusive_mirror={:?}",
            self.source_visits
        );
        for (bytes, group) in by_operation.into_iter().take(4) {
            let nvn::AliasPosition::Operation(index) = group[0].index else {
                continue;
            };
            let Some(point) = program.access_points().iter().find(|p| p.index == index) else {
                continue;
            };
            let surfaces: HashSet<_> = group
                .iter()
                .filter(|b| !b.to_raw)
                .map(|b| b.image.surface.identity())
                .collect();
            let mut formats = BTreeMap::new();
            for bridge in group {
                let shape = bridge.image.geometry.region.as_ref().unwrap();
                *formats
                    .entry(shape.dispatch_shape(&bridge.mask).2.as_raw())
                    .or_insert(0u64) += bridge.bytes();
            }
            let mut formats: Vec<_> = formats.into_iter().collect();
            formats.sort_unstable_by_key(|(_, bytes)| std::cmp::Reverse(*bytes));
            eprintln!(
                "nvn.alias_operation index={index} regions={} exact_bytes={bytes} acquired_surfaces={} top_formats_by_bytes={:?}",
                group.len(),
                surfaces.len(),
                &formats[..formats.len().min(8)]
            );
            for g in point.materials.iter().flatten() {
                let rows = g.texture_accesses();
                let matched: HashSet<_> = rows
                    .clone()
                    .map(|r| r.surface.identity())
                    .filter(|id| surfaces.contains(id))
                    .collect();
                eprintln!(
                    "nvn.alias_material index={index} id={:x} rows={} acquired_surface_intersection={}",
                    g.identity(),
                    rows.len(),
                    matched.len()
                );
            }
        }
    }
}
