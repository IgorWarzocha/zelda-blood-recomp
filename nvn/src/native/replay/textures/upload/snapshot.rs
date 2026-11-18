//! Select immutable mip sources before spending upload memory or GPU work.
use super::*;
use std::ops::Range;

pub(super) struct Selection {
    pub parts: Vec<plan::Part>,
    pub ranges: Vec<Range<usize>>,
    pub scratch_bytes: u64,
    pub texel_bytes: Vec<u64>,
}

impl Executor {
    pub(super) fn select_snapshot_upload(
        &mut self,
        serial: u64,
        desc: layout::TexDesc,
        allocation: layout::Layout,
        extent: v::Extent3D,
        info: layout::FormatInfo,
        bytes: &[u8],
        canonical: &readback::Canonical,
        image_generation: u64,
    ) -> Result<Selection, Error> {
        let mut selected = Selection {
            parts: Vec::new(),
            ranges: Vec::new(),
            scratch_bytes: 0,
            texel_bytes: Vec::new(),
        };
        let comparable = canonical.image_generation.checked_add(1) == Some(image_generation)
            && canonical.bytes.len() == bytes.len();
        for layer in 0..allocation.layers {
            for level in 0..desc.level_count() {
                let geometry = allocation
                    .level_geometry(&desc, level, layer)
                    .map_err(texture_error)?;
                if comparable {
                    let coverage =
                        self.texture_coverage(serial, desc, layer, level, 0..geometry.slices)?;
                    if coverage
                        .iter()
                        .all(|r| canonical.bytes[r.clone()] == bytes[r.clone()])
                    {
                        continue;
                    }
                }
                // Keep the complete storage envelope of each changed mip,
                // including GOB/row padding. Detile word loads stay within an
                // initialized mip even when neighbouring mips were not staged.
                let end = if level + 1 < desc.level_count() {
                    allocation
                        .level_geometry(&desc, level + 1, layer)
                        .map_err(texture_error)?
                        .base
                } else {
                    u64::from(layer + 1)
                        .checked_mul(allocation.layer_size)
                        .ok_or(Error::Argument)?
                };
                let start = usize::try_from(geometry.base).map_err(|_| Error::Argument)?;
                let end = usize::try_from(end.min(allocation.size)).map_err(|_| Error::Argument)?;
                if start >= end || end > bytes.len() {
                    return Err(Error::Argument);
                }
                if let Some(last) = selected.ranges.last_mut().filter(|r| r.end == start) {
                    last.end = end;
                } else {
                    selected.ranges.push(start..end);
                }
                let extent = v::Extent3D {
                    width: (extent.width >> level).max(1),
                    height: (extent.height >> level).max(1),
                    depth: (extent.depth >> level).max(1),
                };
                for &aspect in plan::aspects(info) {
                    let detile = plan::parameters(desc, geometry, info, aspect)?;
                    let scratch = u64::from(detile.output_row)
                        .checked_mul(u64::from(detile.rows))
                        .and_then(|n| n.checked_mul(u64::from(detile.slices)))
                        .and_then(|n| n.checked_add(3))
                        .map(|n| n & !3)
                        .ok_or(Error::Argument)?;
                    selected.scratch_bytes = selected.scratch_bytes.max(scratch);
                    selected.parts.push(plan::Part {
                        level,
                        layer,
                        extent,
                        aspect,
                        detile,
                    });
                }
                selected.texel_bytes.push(
                    u64::from(geometry.row_bytes)
                        * u64::from(geometry.rows)
                        * u64::from(geometry.slices),
                );
            }
        }
        Ok(selected)
    }
}

pub(super) fn report(full: usize, selected: &Selection) {
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static FULL: AtomicU64 = AtomicU64::new(0);
    static STAGED: AtomicU64 = AtomicU64::new(0);
    static EMPTY: AtomicU64 = AtomicU64::new(0);
    let calls = CALLS.fetch_add(1, Ordering::Relaxed) + 1;
    FULL.fetch_add(full as u64, Ordering::Relaxed);
    STAGED.fetch_add(
        selected.ranges.iter().map(|r| r.len() as u64).sum(),
        Ordering::Relaxed,
    );
    EMPTY.fetch_add(u64::from(selected.parts.is_empty()), Ordering::Relaxed);
    if calls.is_power_of_two() {
        eprintln!(
            "nvn: immutable texture upload selections={calls} full_source_bytes={} staged_mip_bytes={} unchanged_texel_sources={}; exact changed mip storage envelopes, canonical padding retained without unused staging",
            FULL.load(Ordering::Relaxed),
            STAGED.load(Ordering::Relaxed),
            EMPTY.load(Ordering::Relaxed)
        );
    }
}
