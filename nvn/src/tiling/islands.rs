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
    // The scratch buffers remain all-zero between calls; only touched cells
    // are cleared on exit.
    struct GridScratch {
        grid: Vec<u128>,
        row_dirty: Vec<u64>,
    }
    thread_local! {
        static GRID: std::cell::RefCell<GridScratch> = const {
            std::cell::RefCell::new(GridScratch {
                grid: Vec::new(),
                row_dirty: Vec::new(),
            })
        };
    }
    let pitch = u64::from(g.row_bytes.div_ceil(64));
    let block = 1u64 << g.tile_h;
    let tile_shift = 9 + g.tile_h;
    let tile_bytes = 1u64 << tile_shift;
    GRID.with(|cell| {
        let mut scratch = cell.borrow_mut();
        if scratch.grid.len() < cells {
            scratch.grid.resize(cells, 0);
        }
        let dirty_words = height.div_ceil(64);
        if scratch.row_dirty.len() < dirty_words {
            scratch.row_dirty.resize(dirty_words, 0);
        }
        let GridScratch { grid, row_dirty } = &mut *scratch;
        let grid = &mut grid[..cells];
        let row_dirty = &mut row_dirty[..dirty_words];
        let mut min_row = usize::MAX;
        let mut max_row = 0usize;
        let mut min_col = usize::MAX;
        let mut max_col = 0usize;

        let result = (|| -> Result<Vec<Window>, &'static str> {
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
                        let tx = tile % pitch;
                        let cols = whole.min(pitch - tx);
                        let ty = tile / pitch * block;
                        if tx < u64::from(left)
                            || tx + cols > u64::from(right)
                            || ty < u64::from(top)
                            || ty + block > u64::from(bottom)
                        {
                            return Err("outside_window");
                        }
                        let r0 = (ty - u64::from(top)) as usize;
                        let r1 = r0 + block as usize - 1;
                        let c0 = (tx - u64::from(left)) as usize;
                        let c1 = c0 + cols as usize - 1;
                        min_row = min_row.min(r0);
                        max_row = max_row.max(r1);
                        min_col = min_col.min(c0);
                        max_col = max_col.max(c1);
                        for row in r0..=r1 {
                            row_dirty[row >> 6] |= 1u64 << (row & 63);
                            let first = row * width + c0;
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
                    min_row = min_row.min(row);
                    max_row = max_row.max(row);
                    min_col = min_col.min(col);
                    max_col = max_col.max(col);
                    row_dirty[row >> 6] |= 1u64 << (row & 63);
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
            if min_row <= max_row {
                let col_left = left + min_col as u32;
                for band in min_row..=max_row {
                    if (row_dirty[band >> 6] & (1u64 << (band & 63))) == 0 {
                        continue;
                    }
                    let row_start = band * width;
                    let gobs = &grid[row_start + min_col..=row_start + max_col];
                    let y = (top + band as u32) * 8;
                    if !partial || gobs.iter().all(|g| *g == ALL_ROWS * u128::from(*g as u16)) {
                        sweep(gobs, 0, y..y + 8, col_left, limit, &mut rects)
                            .ok_or("rectangle_limit")?;
                    } else {
                        for lane in 0..8 {
                            sweep(
                                gobs,
                                lane * 16,
                                y + lane..y + lane + 1,
                                col_left,
                                limit,
                                &mut rects,
                            )
                            .ok_or("rectangle_limit")?;
                        }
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
        })();

        if min_row <= max_row {
            for band in min_row..=max_row {
                if (row_dirty[band >> 6] & (1u64 << (band & 63))) != 0 {
                    let row_start = band * width;
                    grid[row_start + min_col..=row_start + max_col].fill(0);
                }
            }
            row_dirty[min_row >> 6..=(max_row >> 6)].fill(0);
        }
        result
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
    let mut col = 0;
    while col < gobs.len() {
        let gob = gobs[col];
        let x = (left + col as u32) * 16;
        if gob == 0 {
            if let Some(r) = run.take() {
                emit(r)?;
            }
            col += 1;
            while col < gobs.len() && gobs[col] == 0 {
                col += 1;
            }
            continue;
        }
        if gob == u128::MAX {
            let start = run.take().map_or(x, |r| r.start);
            col += 1;
            while col < gobs.len() && gobs[col] == u128::MAX {
                col += 1;
            }
            run = Some(start..(left + col as u32) * 16);
            continue;
        }
        let mut row = (gob >> shift) as u16;
        if row == 0 {
            if let Some(r) = run.take() {
                emit(r)?;
            }
            col += 1;
            continue;
        }
        if row == u16::MAX {
            match &mut run {
                Some(r) => r.end = x + 16,
                None => run = Some(x..x + 16),
            }
            col += 1;
            continue;
        }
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
        col += 1;
    }
    if let Some(r) = run {
        emit(r)?;
    }
    Some(())
}
