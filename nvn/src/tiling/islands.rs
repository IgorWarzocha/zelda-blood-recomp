//! Exact 32-bit rectangles in original block-linear GOB order.
use super::{
    region::{Region, SCRATCH},
    window::Window,
};
use ash::vk;
use std::ops::Range;

const GOB_RECTS: usize = 8;
const TEXEL_RECTS: usize = 12;
const TEXEL_INTERVALS: usize = 4096;
const ALL_ROWS: u128 = u128::MAX / u16::MAX as u128;

struct Rect {
    x: Range<u32>,
    y: Range<u32>,
}

pub(super) fn supports(region: &Region) -> bool {
    let g = region.geometry;
    matches!(
        region.aspect(),
        vk::ImageAspectFlags::COLOR | vk::ImageAspectFlags::DEPTH
    ) && region.stride == 0
        && region.chunks.len() == 1
        && region.image.extent[2] == 1
        && region.image.offset[2] == 0
        && g.tile_d == 0
        && (g.block.bytes, g.block.width, g.block.height) == (4, 1, 1)
}

pub(super) fn windows(
    region: &Region,
    old: &Window,
    exact: &[Range<u64>],
    allow_texels: bool,
) -> Result<Vec<Window>, &'static str> {
    if !supports(region) {
        return Err("island_geometry");
    }
    let g = region.geometry;
    let partial = exact
        .iter()
        .any(|r| ((r.start ^ g.base) | (r.end ^ g.base)) & 511 != 0);
    if partial && !allow_texels {
        return Err("partial_gob");
    }
    if partial && exact.len() > TEXEL_INTERVALS {
        return Err("interval_limit");
    }
    let [x, y, _] = old.origin;
    let (left, top, right, bottom) = if partial {
        (
            x / 64,
            y / 8,
            (x + old.row).div_ceil(64),
            (y + old.rows).div_ceil(8),
        )
    } else {
        (
            x.div_ceil(64),
            y.div_ceil(8),
            (x + old.row) / 64,
            (y + old.rows) / 8,
        )
    };
    let width = right.checked_sub(left).ok_or("island_extent")? as usize;
    let height = bottom.checked_sub(top).ok_or("island_extent")? as usize;
    let cells = width.checked_mul(height).ok_or("island_extent")?;
    if cells == 0 || cells > (SCRATCH / 512) as usize {
        return Err("island_extent");
    }

    // One row-major texel mask per GOB. Whole GOBs need one assignment;
    // only the ends of authority intervals touch the 16-byte sector inverse.
    thread_local! {
        static GRID: std::cell::RefCell<Vec<u128>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let pitch = u64::from(g.row_bytes.div_ceil(64));
    let block = 1u64 << g.tile_h;
    let tile_shift = 9 + g.tile_h;
    let tile_bytes = 1u64 << tile_shift;
    GRID.with(|cell| {
        let mut grid = cell.borrow_mut();
        grid.clear();
        grid.resize(cells, 0);
        let mut selected = 0;
        for r in exact {
            let mut at = r.start.checked_sub(g.base).ok_or("outside_window")?;
            let end = r.end.checked_sub(g.base).ok_or("outside_window")?;
            if (at | end) & 3 != 0 {
                return Err("partial_texel");
            }
            selected += end - at;
            while at < end {
                let gob = at / 512;
                let tile = gob / block;
                // Consecutive complete tiles in one physical tile row form
                // one rectangle. Fill its row slices rather than inverting
                // every 512-byte GOB separately. Never span a pitch wrap.
                let whole = (end - at) >> tile_shift;
                if at & (tile_bytes - 1) == 0 && whole != 0 {
                    let x = tile % pitch;
                    let cols = whole.min(pitch - x);
                    let y = tile / pitch * block;
                    if x < u64::from(left)
                        || x + cols > u64::from(right)
                        || y < u64::from(top)
                        || y + block > u64::from(bottom)
                    {
                        return Err("outside_window");
                    }
                    let offset =
                        (y - u64::from(top)) as usize * width + (x - u64::from(left)) as usize;
                    for row in 0..block as usize {
                        let first = offset + row * width;
                        grid[first..first + cols as usize].fill(u128::MAX);
                    }
                    at += cols * tile_bytes;
                    continue;
                }
                let col = (tile % pitch)
                    .checked_sub(u64::from(left))
                    .ok_or("outside_window")? as usize;
                let row = (tile / pitch * block + gob % block)
                    .checked_sub(u64::from(top))
                    .ok_or("outside_window")? as usize;
                if col >= width || row >= height {
                    return Err("outside_window");
                }
                let lo = (at % 512) as u32;
                let bytes = (end - at).min(u64::from(512 - lo)) as u32;
                let bits = &mut grid[row * width + col];
                if bytes == 512 {
                    *bits = u128::MAX;
                } else {
                    *bits |= lanes(lo, lo + bytes);
                }
                at += u64::from(bytes);
            }
        }

        let limit = if partial { TEXEL_RECTS } else { GOB_RECTS };
        let mut rects = Vec::new();
        for (band, gobs) in grid.chunks_exact(width).enumerate() {
            let y = (top + band as u32) * 8;
            if !partial || gobs.iter().all(|g| *g == ALL_ROWS * u128::from(*g as u16)) {
                sweep(gobs, 0, y..y + 8, left, limit, &mut rects).ok_or("rectangle_limit")?;
            } else {
                for lane in 0..8 {
                    sweep(
                        gobs,
                        lane * 16,
                        y + lane..y + lane + 1,
                        left,
                        limit,
                        &mut rects,
                    )
                    .ok_or("rectangle_limit")?;
                }
            }
        }

        let windows = rects
            .into_iter()
            .map(|r| {
                let bx = r.x.start * 4;
                let by = r.y.start;
                let row = (r.x.end - r.x.start) * 4;
                let rows = r.y.end - by;
                if bx < x || by < y || bx + row > x + old.row || by + rows > y + old.rows {
                    return None;
                }
                let mut image = old.image;
                image.offset[0] += (bx - x) / 4;
                image.offset[1] += by - y;
                image.extent = [row / 4, rows, 1];
                Some(Window {
                    image,
                    origin: [bx, by, 0],
                    row,
                    rows,
                    size: row * rows,
                })
            })
            .collect::<Option<Vec<_>>>()
            .ok_or("outside_window")?;
        // All emitted pixels are selected by the inverse above. Equal byte
        // cardinality proves that there is no uncovered selected lane either.
        (windows.iter().map(|w| u64::from(w.size)).sum::<u64>() == selected)
            .then_some(windows)
            .ok_or("incomplete_cover")
    })
}

fn lanes(at: u32, end: u32) -> u128 {
    // The 128 physical words in a GOB are a fixed permutation of its
    // 16x8 texels. Difference two prefixes for the exact word interval.
    const PREFIX: [u128; 129] = {
        let mut p = [0; 129];
        let mut word = 0;
        while word < 128 {
            let sector = word / 4;
            let x = (sector & 16) / 2 + (sector & 4) + word % 4;
            let y = (sector & 8) / 2 + (sector & 3);
            p[word + 1] = p[word] | (1u128 << (16 * y + x));
            word += 1;
        }
        p
    };
    PREFIX[(end / 4) as usize] ^ PREFIX[(at / 4) as usize]
}

fn sweep(
    gobs: &[u128],
    shift: u32,
    y: Range<u32>,
    left: u32,
    limit: usize,
    rects: &mut Vec<Rect>,
) -> Option<()> {
    let mut run: Option<Range<u32>> = None;
    let mut emit = |x| {
        if let Some(r) = rects.iter_mut().find(|r| r.x == x && r.y.end == y.start) {
            r.y.end = y.end;
        } else if rects.len() == limit {
            return None;
        } else {
            rects.push(Rect { x, y: y.clone() });
        }
        Some(())
    };
    for (col, gob) in gobs.iter().enumerate() {
        let x = (left + col as u32) * 16;
        let mut row = (gob >> shift) as u16;
        if row & 1 == 0
            && let Some(r) = run.take()
        {
            emit(r)?;
        }
        while row != 0 {
            let start = row.trailing_zeros();
            let end = start + (row >> start).trailing_ones();
            let r = run.take().map_or(x + start, |r| r.start)..x + end;
            if end == 16 {
                run = Some(r);
                break;
            }
            emit(r)?;
            row &= u16::MAX << end;
        }
    }
    if let Some(r) = run {
        emit(r)?;
    }
    Some(())
}
