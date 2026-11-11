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
        if let Some(ranges) = self.textures[&serial].coverage.get(&local) {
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
        self.textures
            .get_mut(&serial)
            .unwrap()
            .coverage
            .insert(local, ranges.clone());
        Ok(ranges)
    }
}
