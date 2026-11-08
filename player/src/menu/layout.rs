//! Row rectangles in window pixels. The raster and the pointer use the same ones.

pub fn row_rect(index: usize, width: u32) -> (i32, i32, i32, i32) {
    let x = 48;
    let y = 96 + index as i32 * 36;
    let w = (width as i32 - 96).max(200);
    (x, y, w, 32)
}

pub fn tab_rect(index: usize) -> (i32, i32, i32, i32) {
    (48 + index as i32 * 140, 40, 128, 28)
}

pub fn contains(rect: (i32, i32, i32, i32), point: (f32, f32)) -> bool {
    let (x, y, w, h) = rect;
    point.0 >= x as f32
        && point.0 < (x + w) as f32
        && point.1 >= y as f32
        && point.1 < (y + h) as f32
}
