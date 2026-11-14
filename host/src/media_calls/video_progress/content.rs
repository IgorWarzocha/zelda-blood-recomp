//! Exact limited-BT.709 content classification of the delivered rectangle.
use super::Region;

pub(super) struct Content {
    pub visible: usize,
    pub peak: i32,
    pub y_min: u8,
    pub y_max: u8,
}

pub(super) fn classify(bytes: &[u8], width: usize, height: usize, region: &Region) -> Content {
    let chroma_stride = 2 * width.div_ceil(2);
    let y_len = width * height;
    let right = region.x + region.cols;
    let bottom = region.y + region.rows;
    let mut result = Content {
        visible: 0,
        peak: 0,
        y_min: 255,
        y_max: 0,
    };
    for row in region.y..bottom {
        for &y in &bytes[row * width + region.x..row * width + right] {
            result.y_min = result.y_min.min(y);
            result.y_max = result.y_max.max(y);
        }
    }
    let (mut u_min, mut u_max, mut v_min, mut v_max) = (255u8, 0u8, 255u8, 0u8);
    for row in region.y / 2..bottom.div_ceil(2) {
        let start = y_len + row * chroma_stride;
        for uv in bytes[start + 2 * (region.x / 2)..start + 2 * right.div_ceil(2)].chunks_exact(2) {
            u_min = u_min.min(uv[0]);
            u_max = u_max.max(uv[0]);
            v_min = v_min.min(uv[1]);
            v_max = v_max.max(uv[1]);
        }
    }
    // Independent extrema overestimate each real RGB channel. A black bound
    // therefore proves every delivered pixel black, including chromatic black;
    // it never samples a subset or approximates the acceptance predicate.
    let chroma_bound = (459 * (i32::from(v_max) - 128))
        .max(-55 * (i32::from(u_min) - 128) - 136 * (i32::from(v_min) - 128))
        .max(541 * (i32::from(u_max) - 128));
    if 298 * (i32::from(result.y_max) - 16).max(0) + chroma_bound + 128 < 1024 {
        return result;
    }
    // One NV12 chroma pair serves four pixels. Reuse its exact RGB maximum
    // contribution and clip each block to odd-origin and truncated crops.
    for uv_row in region.y / 2..bottom.div_ceil(2) {
        for uv_col in region.x / 2..right.div_ceil(2) {
            let uv = y_len + uv_row * chroma_stride + 2 * uv_col;
            let d = i32::from(bytes[uv]) - 128;
            let e = i32::from(bytes[uv + 1]) - 128;
            let chroma = (459 * e).max(-55 * d - 136 * e).max(541 * d);
            for row in (2 * uv_row).max(region.y)..(2 * uv_row + 2).min(bottom) {
                for &y in &bytes[row * width + (2 * uv_col).max(region.x)
                    ..row * width + (2 * uv_col + 2).min(right)]
                {
                    let raw = 298 * (i32::from(y) - 16).max(0) + chroma + 128;
                    result.visible += usize::from(raw >= 1024);
                    result.peak = result.peak.max((raw >> 8).clamp(0, 255));
                }
            }
        }
    }
    result
}
