//! CPU picture of the open menu. The desktop copies it; this does not present.

use cfg::Settings;

use super::font;
use super::layout;
use super::model::{Menu, Row};

pub fn paint(pixels: &mut [u8], menu: &Menu, settings: &Settings, overlay: &str, log_status: &str) {
    let width = menu.width.max(1);
    let height = menu.height.max(1);
    if pixels.len() < width as usize * height as usize * 4 {
        return;
    }
    pixels.fill(0);
    if !menu.open && overlay.is_empty() {
        return;
    }
    if menu.open {
        paint_menu(pixels, width, menu, settings, log_status);
    }
    let mut y = 12;
    for line in overlay.lines() {
        if line.is_empty() {
            continue;
        }
        let x = width as i32 - line.len() as i32 * 8 - 16;
        font::text(pixels, width * 4, (x, y), line, [255, 255, 255, 230]);
        y += 14;
    }
}

fn paint_menu(pixels: &mut [u8], width: u32, menu: &Menu, settings: &Settings, log_status: &str) {
    dim(pixels);
    font::text(pixels, width * 4, (48, 12), "SETTINGS", [237, 194, 84, 255]);
    for (index, name) in Menu::tabs().iter().enumerate() {
        let (x, y, w, h) = layout::tab_rect(index);
        let color = if index == menu.tab {
            [70, 58, 28, 255]
        } else {
            [28, 28, 28, 255]
        };
        rect(pixels, width, x, y, w, h, color);
        font::text(
            pixels,
            width * 4,
            (x + 8, y + 8),
            name,
            [240, 236, 220, 255],
        );
    }
    for (index, row) in menu.rows().iter().enumerate() {
        let (x, y, w, h) = layout::row_rect(index, width);
        let bg = if index == menu.cursor {
            [64, 52, 24, 255]
        } else {
            [20, 20, 20, 230]
        };
        rect(pixels, width, x, y, w, h, bg);
        let (label, value) = row_text(row, settings, log_status);
        font::text(
            pixels,
            width * 4,
            (x + 8, y + 10),
            label,
            [240, 236, 220, 255],
        );
        let value_x = x + w - value.len() as i32 * 8 - 8;
        font::text(
            pixels,
            width * 4,
            (value_x, y + 10),
            &value,
            [190, 210, 170, 255],
        );
    }
}

fn row_text<'a>(row: &'a Row, settings: &Settings, log_status: &'a str) -> (&'a str, String) {
    match *row {
        Row::Setting { key, label } => {
            let value = settings
                .value(&format!("TOTK_{key}"))
                .unwrap_or_else(|_| "?".into());
            (label, value)
        }
        Row::Action { label, action } => {
            let value = if matches!(
                action,
                super::model::Action::PerfStart | super::model::Action::PerfStop
            ) {
                log_status.to_string()
            } else {
                String::new()
            };
            (label, value)
        }
    }
}

fn dim(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        pixel[0] /= 3;
        pixel[1] /= 3;
        pixel[2] /= 3;
        pixel[3] = 255;
    }
}

fn rect(pixels: &mut [u8], width: u32, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
    for dy in 0..h {
        for dx in 0..w {
            let px = x + dx;
            let py = y + dy;
            if px < 0 || py < 0 || px as u32 >= width {
                continue;
            }
            let offset = ((py as u32 * width) + px as u32) as usize * 4;
            if offset + 3 >= pixels.len() {
                continue;
            }
            pixels[offset..offset + 4].copy_from_slice(&color);
        }
    }
}
