//! Exact immutable layout plans survive transient guest texture wrappers.
use super::*;

impl Executor {
    pub(in crate::native::replay::textures) fn texture_coverage(
        &mut self,
        serial: u64,
        d: layout::TexDesc,
        layer: u32,
        level: u32,
        slices: std::ops::Range<u32>,
    ) -> Result<std::sync::Arc<[std::ops::Range<usize>]>, Error> {
        let local = (layer, level, slices.start, slices.end);
        if let Some(ranges) = self
            .textures
            .get(&serial)
            .and_then(|t| t.coverage.get(&local))
        {
            return Ok(ranges.clone());
        }
        // Every immutable TexDesc address input, plus exact selected slices.
        // Swizzles/views/serials do not change the tiled texel byte footprint.
        let key = [
            d.target,
            d.format,
            d.flags,
            d.samples,
            d.width,
            d.height,
            d.depth,
            d.levels,
            d.stride,
            u32::from(d.packaged),
            layer,
            level,
            slices.start,
            slices.end,
        ];
        let ranges = if let Some(ranges) = self.texture_coverage.get(&key) {
            ranges.clone()
        } else {
            let ranges: std::sync::Arc<[std::ops::Range<usize>]> =
                layout::retile_ranges(&d, level, layer, slices)
                    .map_err(texture_error)?
                    .into();
            self.texture_coverage.insert(key, ranges.clone());
            let count = self.texture_coverage.len();
            if count.is_power_of_two() && count <= 65536 {
                eprintln!(
                    "nvn: immutable texture coverage plans={count} latest_ranges={}; shared across texture serials, exact padding/slice holes retained",
                    ranges.len()
                );
            }
            ranges
        };
        if let Some(texture) = self.textures.get_mut(&serial) {
            texture.coverage.insert(local, ranges.clone());
        }
        Ok(ranges)
    }

    pub(in crate::native::replay::textures) fn owned_texture_coverage(
        &self,
        serial: u64,
        ranges: std::sync::Arc<[std::ops::Range<usize>]>,
    ) -> std::sync::Arc<[std::ops::Range<usize>]> {
        let Some(owner) = self.textures.get(&serial).and_then(|t| t.resident.as_ref()) else {
            return ranges;
        };
        if owner.overwritten.is_empty() {
            return ranges;
        }
        subtract_ranges(&ranges, &owner.overwritten).into()
    }

    pub(in crate::native::replay::textures) fn same_texture_texels(
        &mut self,
        serial: u64,
        d: layout::TexDesc,
        before: &[u8],
        after: &[u8],
    ) -> Result<bool, Error> {
        let layout = layout::layout(&d).map_err(texture_error)?;
        if before.len() != after.len() || before.len() as u64 != layout.size {
            return Err(Error::Argument);
        }
        for layer in 0..layout.layers {
            for level in 0..d.level_count() {
                let geometry = layout::level_geometry(&d, level, layer).map_err(texture_error)?;
                let ranges = self.texture_coverage(serial, d, layer, level, 0..geometry.slices)?;
                if ranges.iter().any(|r| before[r.clone()] != after[r.clone()]) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

/// Both inputs are sorted unions. Keep only bytes not superseded by a later
/// ordered GPU writer; never widen to padding or another alias's texels.
pub(super) fn subtract_ranges(
    ranges: &[std::ops::Range<usize>],
    removed: &[std::ops::Range<usize>],
) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut first = 0;
    for range in ranges {
        while first < removed.len() && removed[first].end <= range.start {
            first += 1
        }
        let mut cursor = range.start;
        let mut cut = first;
        while cut < removed.len() && removed[cut].start < range.end {
            if cursor < removed[cut].start {
                out.push(cursor..removed[cut].start.min(range.end));
            }
            cursor = cursor.max(removed[cut].end);
            if cursor >= range.end {
                break;
            }
            cut += 1;
        }
        if cursor < range.end {
            out.push(cursor..range.end)
        }
    }
    out
}
