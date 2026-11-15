//! Native loading screen shared by offline preparation and attach-to-run.
mod render;
use input::GameWindow;
pub use render::{HEIGHT, Snapshot, Unit, WIDTH, pixels};
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};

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
    let status = values.get("phase").map(String::as_str).unwrap_or("waiting");
    let terminal = matches!(status, "failed" | "incomplete" | "done" | "cancelled");
    let title = match status {
        "failed" => "Shader preparation failed",
        "incomplete" => "Shader preparation incomplete",
        "done" => "Shader preparation complete",
        "cancelled" => "Preparation cancelled",
        _ if cancelling => "Cancelling preparation",
        _ => "Preparing shaders",
    };
    let message = match status {
        "failed" => Some("Check the preparation log, then try again."),
        "incomplete" => Some("Some shaders could not be prepared. Check the preparation log."),
        "done" | "cancelled" => Some(""),
        _ if cancelling => Some("Stopping workers"),
        _ => None,
    };
    let fallback = match status {
        "connecting" => "Connecting to compiler",
        "producer-check" => "Checking shader compiler",
        "building" => "Building shader compiler",
        "mirroring" => "Reading shader inputs",
        "discovering" => "Scanning shaders",
        _ => "",
    };
    let detail = if cancelling || terminal {
        ""
    } else {
        values
            .get("detail")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback)
    };
    let unit = match values.get("unit").map(String::as_str) {
        Some("bytes") => Unit::Bytes,
        Some("files") => Unit::Files,
        _ => Unit::Jobs,
    };
    pixels(
        &Snapshot {
            title,
            completed: number(values, "completed"),
            total: number(values, "total"),
            unit,
            detail,
            message,
            animate: !terminal,
        },
        seconds,
    )
}
