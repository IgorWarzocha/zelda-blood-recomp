//! Stop a diagnostic run before constructing or submitting an oversized alias batch.
use super::*;
use std::{collections::HashSet, sync::LazyLock};

static ENABLED: LazyLock<bool> =
    LazyLock::new(|| std::env::var_os("ZELDA_NVN_PREFLIGHT_ALIASES").is_some());

#[derive(Default)]
pub(super) struct Audit {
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
                    .filter_map(|a| a.material.as_ref())
                    .filter(|g| seen.insert(g.as_ptr()))
                {
                    material_rows += g.len();
                    material_writes += g.iter().filter(|a| a.write).count();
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
            return Err(fault(
                "diagnostic alias preflight stopped before device recording and queue submission",
            ));
        }
        Ok(())
    }
}
