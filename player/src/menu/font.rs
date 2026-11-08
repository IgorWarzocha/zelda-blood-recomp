//! 3x5 glyphs, drawn at 2x. Enough for the menu labels.

pub fn text(pixels: &mut [u8], stride: u32, origin: (i32, i32), text: &str, color: [u8; 4]) -> i32 {
    let mut x = origin.0;
    for ch in text.chars() {
        stamp(pixels, stride, (x, origin.1), ch, color);
        x += 8;
    }
    x
}

fn stamp(pixels: &mut [u8], stride: u32, origin: (i32, i32), ch: char, color: [u8; 4]) {
    let rows = glyph(ch.to_ascii_uppercase());
    for (row, bits) in rows.iter().enumerate() {
        for col in 0..3 {
            if bits & (1 << (2 - col)) == 0 {
                continue;
            }
            fill(
                pixels,
                stride,
                origin.0 + col * 2,
                origin.1 + row as i32 * 2,
                2,
                2,
                color,
            );
        }
    }
}

fn fill(pixels: &mut [u8], stride: u32, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
    let width = stride / 4;
    for dy in 0..h {
        for dx in 0..w {
            let px = x + dx;
            let py = y + dy;
            if px < 0 || py < 0 || px as u32 >= width {
                continue;
            }
            let offset = (py as u32 * width + px as u32) as usize * 4;
            if offset + 3 >= pixels.len() {
                continue;
            }
            pixels[offset..offset + 4].copy_from_slice(&color);
        }
    }
}

fn glyph(ch: char) -> [u8; 5] {
    match ch {
        'A' => [0b010, 0b101, 0b111, 0b101, 0b101],
        'B' => [0b110, 0b101, 0b110, 0b101, 0b110],
        'C' => [0b011, 0b100, 0b100, 0b100, 0b011],
        'D' => [0b110, 0b101, 0b101, 0b101, 0b110],
        'E' => [0b111, 0b100, 0b110, 0b100, 0b111],
        'F' => [0b111, 0b100, 0b110, 0b100, 0b100],
        'G' => [0b011, 0b100, 0b101, 0b101, 0b011],
        'H' => [0b101, 0b101, 0b111, 0b101, 0b101],
        'I' => [0b111, 0b010, 0b010, 0b010, 0b111],
        'L' => [0b100, 0b100, 0b100, 0b100, 0b111],
        'M' => [0b101, 0b111, 0b101, 0b101, 0b101],
        'N' => [0b101, 0b111, 0b111, 0b101, 0b101],
        'O' => [0b010, 0b101, 0b101, 0b101, 0b010],
        'P' => [0b110, 0b101, 0b110, 0b100, 0b100],
        'R' => [0b110, 0b101, 0b110, 0b101, 0b101],
        'S' => [0b011, 0b100, 0b010, 0b001, 0b110],
        'T' => [0b111, 0b010, 0b010, 0b010, 0b010],
        'U' => [0b101, 0b101, 0b101, 0b101, 0b111],
        'V' => [0b101, 0b101, 0b101, 0b101, 0b010],
        'W' => [0b101, 0b101, 0b101, 0b111, 0b101],
        'Y' => [0b101, 0b101, 0b010, 0b010, 0b010],
        'Z' => [0b111, 0b001, 0b010, 0b100, 0b111],
        'K' => [0b101, 0b110, 0b100, 0b110, 0b101],
        'X' => [0b101, 0b101, 0b010, 0b101, 0b101],
        'J' => [0b001, 0b001, 0b001, 0b101, 0b010],
        'Q' => [0b010, 0b101, 0b101, 0b010, 0b001],
        '0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b110, 0b001, 0b010, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b011, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b110, 0b001, 0b110],
        '6' => [0b011, 0b100, 0b110, 0b101, 0b010],
        '7' => [0b111, 0b001, 0b010, 0b010, 0b010],
        '8' => [0b010, 0b101, 0b010, 0b101, 0b010],
        '9' => [0b010, 0b101, 0b011, 0b001, 0b110],
        '.' => [0b000, 0b000, 0b000, 0b000, 0b010],
        '-' => [0b000, 0b000, 0b111, 0b000, 0b000],
        ':' => [0b000, 0b010, 0b000, 0b010, 0b000],
        '/' => [0b001, 0b001, 0b010, 0b100, 0b100],
        '%' => [0b101, 0b001, 0b010, 0b100, 0b101],
        ' ' => [0, 0, 0, 0, 0],
        _ => [0b111, 0b101, 0b101, 0b101, 0b111],
    }
}
