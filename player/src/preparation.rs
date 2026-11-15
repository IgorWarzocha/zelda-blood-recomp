//! Native loading screen shared by offline preparation and attach-to-run.
use crate::menu::hud_font::Font;
use input::GameWindow;
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};

const WIDTH: u32 = 960;
const HEIGHT: u32 = 540;

pub fn run(directory: &Path) -> Result<(), String> {
    if !directory.is_dir() {
        return Err(format!(
            "preparation run directory missing: {}",
            directory.display()
        ));
    }
    let window = GameWindow::open_loading()?;
    window.resize(input::ClientSize {
        width: WIDTH as i32,
        height: HEIGHT as i32,
    });
    let started = Instant::now();
    let mut cancelling = false;
    let mut ready = false;
    // Programmatic detach must not pass through SDL's close event: that event
    // means a real user cancellation. The PID scopes this to one attachment.
    let detach = directory.join(format!("ui-detach-{}", std::process::id()));
    loop {
        if detach.try_exists().map_err(|error| error.to_string())? {
            std::fs::remove_file(&detach).map_err(|error| error.to_string())?;
            return Ok(());
        }
        let values = read_progress(&directory.join("ui-progress.tsv"));
        let status = values.get("phase").map(String::as_str).unwrap_or("waiting");
        // Closing an error screen detaches it even if backend cleanup failed.
        // It neither publishes lease release nor retries cancellation.
        let dismissible = status == "failed"
            || (matches!(status, "done" | "incomplete" | "cancelled")
                && values
                    .get("lease_released")
                    .is_some_and(|value| value == "true"));
        if window.close_requested() {
            if dismissible {
                return Ok(());
            }
            if !cancelling {
                let marker = directory.join("shader-server/cancelled");
                std::fs::create_dir_all(marker.parent().unwrap()).map_err(|e| e.to_string())?;
                let pending = marker.with_extension("ui-pending");
                std::fs::write(&pending, "requested by preparation window\n")
                    .map_err(|e| e.to_string())?;
                std::fs::rename(pending, marker).map_err(|e| e.to_string())?;
                cancelling = true;
            }
            window.reset_close_request();
        }
        let pixels = paint(&values, started.elapsed().as_secs_f64(), cancelling);
        window.paint_loading(WIDTH, HEIGHT, pixels)?;
        if !ready {
            std::fs::write(directory.join("ui-ready"), "visible\n").map_err(|e| e.to_string())?;
            ready = true;
        }
        std::thread::sleep(Duration::from_millis(125));
    }
}

fn read_progress(path: &Path) -> BTreeMap<String, String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    text.lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

fn number(values: &BTreeMap<String, String>, key: &str) -> Option<u64> {
    values.get(key)?.parse().ok()
}

fn paint(values: &BTreeMap<String, String>, seconds: f64, cancelling: bool) -> Vec<u8> {
    let mut pixels = vec![0; WIDTH as usize * HEIGHT as usize * 4];
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.copy_from_slice(&[16, 20, 23, 255]);
    }
    let font = Font::for_height(1080);
    let status = values.get("phase").map(String::as_str).unwrap_or("waiting");
    let title = match status {
        "failed" => "Shader preparation failed",
        "incomplete" => "Shader preparation incomplete",
        "done" => "Shader preparation complete",
        "cancelled" => "Preparation cancelled",
        _ if cancelling => "Cancelling preparation",
        _ => "Preparing shaders",
    };
    centered(
        &Font::for_height(1800),
        &mut pixels,
        207,
        title,
        [227, 229, 220, 255],
    );
    let completed = number(values, "completed");
    let total = number(values, "total");
    let fraction = completed
        .zip(total)
        .filter(|(done, total)| done <= total)
        .map(|(done, total)| {
            if total == 0 {
                1.0
            } else {
                done as f64 / total as f64
            }
        });
    rect(&mut pixels, 240, 266, 480, 3, [48, 55, 57, 255]);
    if let Some(fraction) = fraction {
        rect(
            &mut pixels,
            240,
            266,
            (480.0 * fraction) as usize,
            3,
            [171, 184, 151, 255],
        );
    } else if !matches!(status, "failed" | "incomplete" | "cancelled" | "done") {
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
    let subtitle = match status {
        "failed" => "Check the preparation log, then try again.".into(),
        "incomplete" => "Some shaders could not be prepared. Check the preparation log.".into(),
        "done" | "cancelled" => String::new(),
        _ if cancelling => "Stopping workers".into(),
        _ => match completed.zip(total) {
            Some((done, total)) if done <= total => progress(
                done,
                total,
                values.get("unit").map(String::as_str).unwrap_or("jobs"),
            ),
            _ => String::new(),
        },
    };
    centered(&font, &mut pixels, 293, &subtitle, [144, 154, 153, 255]);
    if !cancelling && !matches!(status, "failed" | "incomplete" | "cancelled" | "done") {
        let fallback = match status {
            "connecting" => "Connecting to compiler",
            "producer-check" => "Checking shader compiler",
            "building" => "Building shader compiler",
            "mirroring" => "Reading shader inputs",
            "discovering" => "Scanning shaders",
            _ => "",
        };
        let detail = values
            .get("detail")
            .map(|s| s.trim())
            .filter(|s| {
                !s.is_empty()
                    && s.is_ascii()
                    && !s.eq_ignore_ascii_case(title)
                    && font.width(s) <= 800
            })
            .unwrap_or(fallback);
        centered(
            &font,
            &mut pixels,
            if subtitle.is_empty() { 293 } else { 330 },
            detail,
            [144, 154, 153, 255],
        );
    }
    pixels
}

fn progress(done: u64, total: u64, unit: &str) -> String {
    let percent = if total == 0 {
        100.0
    } else {
        (done as u128 * 1000 / total as u128) as f64 / 10.0
    };
    let counts = match unit {
        "bytes" => format!("{} / {}", bytes(done), bytes(total)),
        "files" => format!("{} / {} files", grouped(done), grouped(total)),
        _ => format!("{} / {}", grouped(done), grouped(total)),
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
    font.text(
        pixels,
        WIDTH,
        ((WIDTH as i32 - font.width(text)) / 2, y),
        text,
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
