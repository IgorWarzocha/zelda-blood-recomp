//! Shared native preparation surface for offline work and local game startup.
use crate::menu::hud_font::Font;

pub const WIDTH: u32 = 960;
pub const HEIGHT: u32 = 540;

#[derive(Clone, Copy, Default)]
pub enum Unit {
    Bytes,
    Files,
    #[default]
    Jobs,
}

/// Counts belong to the current phase only. Growing input streams have no total.
pub struct Snapshot<'a> {
    pub title: &'a str,
    pub completed: Option<u64>,
    pub total: Option<u64>,
    pub unit: Unit,
    pub detail: &'a str,
    pub message: Option<&'a str>,
    pub animate: bool,
}

pub fn pixels(view: &Snapshot<'_>, seconds: f64) -> Vec<u8> {
    let mut pixels = [16, 20, 23, 255].repeat((WIDTH * HEIGHT) as usize);
    let font = Font::for_height(1080);
    centered(
        &Font::for_height(1800),
        &mut pixels,
        207,
        view.title,
        [227, 229, 220, 255],
    );
    let counts = view
        .completed
        .zip(view.total)
        .filter(|(done, total)| done <= total);
    rect(&mut pixels, 240, 266, 480, 3, [48, 55, 57, 255]);
    if let Some((done, total)) = counts {
        let fraction = if total == 0 {
            1.0
        } else {
            done as f64 / total as f64
        };
        rect(
            &mut pixels,
            240,
            266,
            (480.0 * fraction) as usize,
            3,
            [171, 184, 151, 255],
        );
    } else if view.animate {
        let offset = ((seconds * 0.55).sin() * 0.5 + 0.5) * 360.0;
        rect(
            &mut pixels,
            240 + offset as usize,
            266,
            120,
            3,
            [171, 184, 151, 255],
        );
    }
    let progress = counts.map(|(done, total)| progress(done, total, view.unit));
    let subtitle = view.message.or(progress.as_deref()).unwrap_or("");
    centered(&font, &mut pixels, 293, subtitle, [144, 154, 153, 255]);
    if !view.detail.is_empty() && !view.detail.eq_ignore_ascii_case(view.title) {
        centered(
            &font,
            &mut pixels,
            if subtitle.is_empty() { 293 } else { 330 },
            view.detail,
            [144, 154, 153, 255],
        );
    }
    pixels
}

fn progress(done: u64, total: u64, unit: Unit) -> String {
    let percent = if total == 0 {
        100.0
    } else {
        (done as u128 * 1000 / total as u128) as f64 / 10.0
    };
    let counts = match unit {
        Unit::Bytes => format!("{} / {}", bytes(done), bytes(total)),
        Unit::Files => format!("{} / {} files", grouped(done), grouped(total)),
        Unit::Jobs => format!("{} / {}", grouped(done), grouped(total)),
    };
    format!("{counts} ({percent:.1}%)")
}

fn bytes(value: u64) -> String {
    let (scale, unit) = match value {
        0..1_000 => return format!("{value} B"),
        1_000..1_000_000 => (1_000.0, "KB"),
        1_000_000..1_000_000_000 => (1_000_000.0, "MB"),
        1_000_000_000..1_000_000_000_000 => (1_000_000_000.0, "GB"),
        _ => (1_000_000_000_000.0, "TB"),
    };
    format!("{:.1} {unit}", value as f64 / scale)
}

fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut output = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index != 0 && (digits.len() - index) % 3 == 0 {
            output.push(',');
        }
        output.push(digit);
    }
    output
}

fn centered(font: &Font, pixels: &mut [u8], y: i32, text: &str, color: [u8; 4]) {
    // Keep machine/action text visible even if a producer supplies a long path.
    let mut fitted = String::new();
    for ch in text
        .chars()
        .filter(|ch| ch.is_ascii() && !ch.is_ascii_control())
    {
        fitted.push(ch);
        if font.width(&fitted) > 880 {
            fitted.pop();
            break;
        }
    }
    font.text(
        pixels,
        WIDTH,
        ((WIDTH as i32 - font.width(&fitted)) / 2, y),
        &fitted,
        color,
    );
}

fn rect(pixels: &mut [u8], x: usize, y: usize, width: usize, height: usize, color: [u8; 4]) {
    for row in y..(y + height).min(HEIGHT as usize) {
        for column in x..(x + width).min(WIDTH as usize) {
            pixels[(row * WIDTH as usize + column) * 4..(row * WIDTH as usize + column) * 4 + 4]
                .copy_from_slice(&color);
        }
    }
}
