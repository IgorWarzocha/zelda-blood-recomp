//! Separate CPU products, real driver work and the final startup join.
use super::{
    HEIGHT, WIDTH,
    font::{rect, text},
    jobs::Snapshot,
    model::Model,
};
const INK: [u8; 4] = [232, 237, 229, 255];
const MUTED: [u8; 4] = [151, 171, 170, 255];
const GREEN: [u8; 4] = [117, 201, 164, 255];
const TRACK: [u8; 4] = [43, 59, 62, 255];

pub(super) fn pixels(model: &Model) -> Vec<u8> {
    let mut p = [17, 24, 29, 255].repeat((WIDTH * HEIGHT) as usize);
    let title = if model.capture_only {
        "PREPARING CAPTURE"
    } else if model.ready {
        "STARTUP DEPENDENCIES JOINED"
    } else {
        "PREPARING GAME"
    };
    text(&mut p, title, 40, 28, 4, INK);
    let elapsed = model.started.elapsed().as_secs();
    let phase = model.startup.0;
    text(
        &mut p,
        &format!(
            "ELAPSED {}M {:02}S   STAGE: {phase}",
            elapsed / 60,
            elapsed % 60
        ),
        40,
        72,
        2,
        MUTED,
    );
    if model.startup.2 != 0 {
        text(
            &mut p,
            &format!("STAGE ITEMS {} / {}", model.startup.1, model.startup.2),
            40,
            96,
            2,
            MUTED,
        );
    }

    let cap = model
        .cpu_limit
        .map_or_else(|| "UNKNOWN".into(), |v| format!("{v} PCT"));
    text(
        &mut p,
        &format!(
            "{} CPU CAP {cap}",
            if model.remote_requested {
                "SERVER"
            } else {
                "LOCAL"
            }
        ),
        650,
        96,
        2,
        MUTED,
    );

    heading(&mut p, "LOCAL GRAPHICS ARTIFACTS", 132);
    if let Some(jobs) = &model.graphics {
        job_lane(&mut p, jobs.snapshot(), 164);
    } else {
        line(&mut p, "INVENTORY NOT OBSERVED", 164);
    }

    heading(&mut p, "LOCAL COMPUTE CPU JOBS", 286);
    let source = model
        .hybrid
        .as_ref()
        .map(|h| &h.local)
        .or(model.sources.as_ref());
    if let Some(source) = source {
        if let Some(jobs) = &source.jobs {
            job_lane(&mut p, jobs.snapshot(), 318);
        } else {
            line(&mut p, "WORKER LIFECYCLE UNKNOWN", 318);
        }
        line(
            &mut p,
            &format!(
                "RECEIVED {} / {} CLAIMED; ACTIVE BATCH ABOVE",
                source.examined + source.typed_done,
                source.total + source.typed_total
            ),
            414,
        );
    } else {
        line(&mut p, "INVENTORY NOT OBSERVED", 318);
    }

    heading(&mut p, "SERVER COMPUTE / TRANSPORT", 452);
    if model.remote_requested {
        let phase = model
            .remote
            .map_or("WAITING FOR SERVER SESSION", |r| r.phase);
        line(&mut p, phase, 484);
        if let Some(h) = &model.hybrid {
            line(
                &mut p,
                &format!(
                    "{} RECEIVED / {} CLAIMED; WORKER STATES UNKNOWN",
                    h.remote_done, h.remote_total
                ),
                508,
            );
        } else {
            line(
                &mut p,
                "COUNTS UNKNOWN UNTIL INVENTORY / RESULTS ARRIVE",
                508,
            );
        }
    } else {
        line(&mut p, "NOT REQUESTED", 484);
    }

    heading(&mut p, "LOCAL VULKAN DRIVER PSOS", 546);
    if let Some(d) = model.driver {
        line(
            &mut p,
            &format!(
                "{} INSTALLED / {} ACCEPTED; INPUT {}",
                d.ready,
                d.accepted,
                if d.receiving { "OPEN" } else { "CLOSED" }
            ),
            578,
        );
        if let Some(j) = model.driver_jobs {
            line(
                &mut p,
                &format!(
                    "QUEUED {}  CREDIT WAIT {}  DRIVER JOB ACTIVE {}  ADMISSIONS {}",
                    j.queued, j.credit_wait, j.running, j.admitted
                ),
                602,
            );
            line(
                &mut p,
                &format!(
                    "CREATED {}  FAILED {}  CANCELLED {}  LAST {}",
                    j.completed,
                    j.failed,
                    j.cancelled,
                    age(j.last_completion)
                ),
                626,
            );
        } else {
            line(&mut p, "DRIVER WORKER STATES NOT OBSERVED", 602);
        }
        let reason = if d.backpressured {
            "WAITING FOR DRIVER QUEUE CAPACITY"
        } else if d.ready < d.accepted {
            "WAITING FOR DRIVER RESULTS / OWNER INSTALLATION"
        } else if d.receiving {
            "DRIVER INPUT OPEN; OTHER STARTUP WORK MAY STILL RUN"
        } else {
            "ACCEPTED PSOS INSTALLED; NOT OVERALL STARTUP READINESS"
        };
        line(&mut p, reason, 650);
    } else {
        line(&mut p, "NO DRIVER STREAM OBSERVED", 578);
    }
    rect(&mut p, 40, 692, WIDTH - 80, 1, TRACK);
    let footer = if model.capture_only {
        "CAPTURE MODE. NOT A GAME READINESS CHECK."
    } else if model.ready {
        "STARTUP JOINED. UNSEEN LIVE SHADERS STILL COMPILE IN GAME."
    } else {
        "CPU ARTIFACTS / DRIVER PSOS / STARTUP JOIN ARE SEPARATE"
    };
    line(&mut p, footer, 714);
    p
}
fn heading(p: &mut [u8], label: &str, y: u32) {
    text(p, label, 40, y, 3, INK);
}
fn line(p: &mut [u8], label: &str, y: u32) {
    text(p, label, 40, y, 2, MUTED);
}
fn age(at: Option<std::time::Instant>) -> String {
    at.map_or_else(
        || "NONE YET".into(),
        |at| format!("{}S AGO", at.elapsed().as_secs()),
    )
}
fn job_lane(p: &mut [u8], s: Snapshot, y: u32) {
    text(
        p,
        &format!(
            "{} JOBS DONE / {} KNOWN   QUEUED {}",
            s.completed, s.total, s.queued
        ),
        40,
        y,
        2,
        GREEN,
    );
    line(
        p,
        &format!(
            "CHECK {}  CREDIT WAIT {}  ADMITTED {}  CHILD {}  VALIDATE {}",
            s.checking, s.credit_wait, s.starting, s.running, s.validating
        ),
        y + 24,
    );
    line(
        p,
        &format!(
            "ADMISSIONS {}  FAILED {}  CANCELLED {}  LAST {}",
            s.admitted,
            s.failed,
            s.cancelled,
            age(s.last_completion)
        ),
        y + 48,
    );
    let state = if s.credit_wait != 0 {
        "WAITING FOR MEMORY CREDITS; OTHER JOBS MAY BE ACTIVE"
    } else if s.running != 0 {
        "OWNED COMPILER CHILDREN RUNNING; OPTIMIZER DETAIL UNOBSERVED"
    } else if s.checking + s.starting + s.validating != 0 {
        "OWNER CHECKING / STARTING CHILD / VALIDATING ARTIFACT"
    } else if s.completed == s.total {
        "CPU JOB BATCH COMPLETE; NOT DRIVER PSO READINESS"
    } else if s.failed + s.cancelled != 0 {
        "BATCH FAILED OR CANCELLED"
    } else {
        "QUEUED FOR LOCAL SUPERVISORS"
    };
    line(p, state, y + 72);
}
