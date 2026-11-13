//! Stable lanes for concurrent work, never a combined readiness percentage.
use super::{
    HEIGHT, WIDTH,
    font::{rect, text},
    model::Model,
};

const INK: [u8; 4] = [232, 237, 229, 255];
const MUTED: [u8; 4] = [151, 171, 170, 255];
const GREEN: [u8; 4] = [117, 201, 164, 255];
const TRACK: [u8; 4] = [43, 59, 62, 255];

pub(super) fn pixels(model: &Model) -> Vec<u8> {
    let mut pixels = [17, 24, 29, 255].repeat((WIDTH * HEIGHT) as usize);
    let title = if model.capture_only {
        "PREPARING CAPTURE"
    } else if model.ready {
        "STARTING GAME"
    } else {
        "PREPARING GAME"
    };
    text(&mut pixels, title, 48, 38, 4, INK);
    let seconds = model.started.elapsed().as_secs();
    let elapsed = format!("ELAPSED {}M {:02}S", seconds / 60, seconds % 60);
    let limit = model
        .cpu_limit
        .map_or_else(|| "UNKNOWN".into(), |value| format!("{value} PCT"));
    let mut status = format!("{elapsed}   CPU LIMIT {limit}");
    if model.remote_requested {
        status.push_str("   5000 JOB CHUNKS");
    }
    text(&mut pixels, &status, 48, 82, 2, MUTED);
    rect(&mut pixels, 48, 116, 864, 1, TRACK);

    text(&mut pixels, "VULKAN PIPELINES", 48, 354, 3, INK);
    if model.remote_requested || model.hybrid.is_some() {
        hybrid_lanes(&mut pixels, model);
    } else {
        source_lanes(&mut pixels, model);
    }
    driver_lane(&mut pixels, model);
    rect(&mut pixels, 48, 468, 864, 1, TRACK);
    let footer = if model.capture_only {
        "CAPTURE MODE. NOT A GAME READINESS CHECK."
    } else if model.remote_requested {
        model
            .remote
            .map_or("WAITING FOR SERVER SESSION", |remote| remote.phase)
    } else if model.sources.is_none() && model.hybrid.is_none() {
        model.startup.0
    } else {
        "NEW RENDER STATES CAN STILL BE DISCOVERED IN GAME."
    };
    text(&mut pixels, footer, 48, 490, 2, MUTED);
    pixels
}

fn hybrid_lanes(pixels: &mut [u8], model: &Model) {
    text(pixels, "DESKTOP COMPILATION", 48, 142, 3, INK);
    text(pixels, "SERVER COMPILATION", 48, 248, 3, INK);
    let Some(hybrid) = model.hybrid else {
        for y in [174, 280] {
            text(pixels, "CLAIM COUNTS UNKNOWN", 48, y, 2, MUTED);
            text(pixels, "WAITING FOR INVENTORY", 48, y + 24, 2, MUTED);
        }
        return;
    };
    let local = hybrid.local;
    let done = local.examined + local.typed_done;
    let total = local.total + local.typed_total;
    text(
        pixels,
        &format!("{done} DONE / {total} CLAIMED"),
        48,
        174,
        2,
        GREEN,
    );
    text(
        pixels,
        &format!("{} COMPILER JOBS ACTIVE", local.active),
        48,
        198,
        2,
        MUTED,
    );
    let optimizer = shader::native::optimizer_progress();
    text(
        pixels,
        &format!("LOCAL OPTIMIZER {} ACTIVE", optimizer.active),
        500,
        174,
        2,
        MUTED,
    );
    text(
        pixels,
        &format!(
            "{} DONE  {} CACHE HITS",
            optimizer.completed, optimizer.cache_hits
        ),
        500,
        198,
        2,
        MUTED,
    );
    bar(pixels, 222, done, total);
    text(
        pixels,
        &format!(
            "{} RECEIVED / {} CLAIMED",
            hybrid.remote_done, hybrid.remote_total
        ),
        48,
        280,
        2,
        GREEN,
    );
    text(
        pixels,
        "CLAIMS GROW. WORKER ACTIVITY UNKNOWN",
        48,
        304,
        2,
        MUTED,
    );
    bar(pixels, 328, hybrid.remote_done, hybrid.remote_total);
}

fn source_lanes(mut pixels: &mut [u8], model: &Model) {
    text(pixels, "ARCHIVE SOURCES", 48, 142, 3, INK);
    text(pixels, "KNOWN COMPUTE VARIANTS", 48, 248, 3, INK);
    let optimizer = shader::native::optimizer_progress();
    text(
        &mut pixels,
        &format!("OPTIMIZER {} ACTIVE", optimizer.active),
        500,
        174,
        2,
        MUTED,
    );
    text(
        &mut pixels,
        &format!(
            "{} DONE  {} CACHE HITS",
            optimizer.completed, optimizer.cache_hits
        ),
        500,
        198,
        2,
        MUTED,
    );
    if let Some(source) = model.sources {
        let archive = if source.total == 0 {
            "NO ARCHIVE SCAN REQUESTED".to_owned()
        } else {
            format!("{} / {} EXAMINED", source.examined, source.total)
        };
        text(&mut pixels, &archive, 48, 174, 2, GREEN);
        text(
            &mut pixels,
            &format!("{} COMPILER JOBS ACTIVE", source.active),
            48,
            198,
            2,
            MUTED,
        );
        bar(&mut pixels, 222, source.examined, source.total);
        let typed = if source.typed_total == 0 {
            "NO RETAINED REQUESTS".to_owned()
        } else {
            format!("{} / {} COMPILED", source.typed_done, source.typed_total)
        };
        text(&mut pixels, &typed, 48, 280, 2, GREEN);
        text(&mut pixels, "EXACT RETAINED REQUESTS", 48, 304, 2, MUTED);
        bar(&mut pixels, 328, source.typed_done, source.typed_total);
    } else {
        text(
            &mut pixels,
            "WAITING FOR SOURCE INVENTORY",
            48,
            182,
            2,
            MUTED,
        );
        text(
            &mut pixels,
            "WAITING FOR RETAINED REQUESTS",
            48,
            288,
            2,
            MUTED,
        );
    }
}

fn driver_lane(mut pixels: &mut [u8], model: &Model) {
    if let Some(driver) = model.driver {
        text(
            &mut pixels,
            &format!("{} READY   {} RECEIVED", driver.ready, driver.accepted),
            48,
            386,
            2,
            GREEN,
        );
        let state = if driver.backpressured {
            "DRIVER QUEUE FULL. COMPILERS WAITING TO SUBMIT."
        } else if driver.receiving {
            "RECEIVING COMPILED SOURCES. TOTAL STILL GROWING."
        } else if driver.ready < driver.accepted {
            "ALL SOURCES RECEIVED. FINISHING DRIVER WORK."
        } else {
            "ALL RECEIVED PIPELINES READY."
        };
        text(&mut pixels, state, 48, 412, 2, MUTED);
        // Only a closed input stream has a fixed pipeline denominator.
        if !driver.receiving {
            bar(&mut pixels, 440, driver.ready, driver.accepted);
        }
    } else {
        text(
            &mut pixels,
            "WAITING FOR FIRST COMPILED SOURCE",
            48,
            394,
            2,
            MUTED,
        );
    }
}

fn bar(pixels: &mut [u8], y: u32, done: usize, total: usize) {
    rect(pixels, 48, y, 864, 4, TRACK);
    if total != 0 {
        let width = (864u128 * done.min(total) as u128 / total as u128) as u32;
        rect(pixels, 48, y, width, 4, GREEN);
    }
}
