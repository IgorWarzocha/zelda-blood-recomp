//! Project actual local startup facts onto the shared preparation surface.
use super::{jobs::Snapshot as Jobs, model::Model};
use player::preparation::{Snapshot, Unit, pixels as render};

pub(super) fn pixels(model: &Model) -> Vec<u8> {
    let title = if model.capture_only {
        "Preparing capture"
    } else if model.ready {
        "Starting game"
    } else {
        "Preparing game"
    };
    let (done, total, detail) = current(model);
    render(
        &Snapshot {
            title,
            completed: done.map(|value| value as u64),
            total: total.map(|value| value as u64),
            unit: Unit::Jobs,
            detail: &detail,
            message: None,
            animate: !model.ready,
        },
        model.started.elapsed().as_secs_f64(),
    )
}

fn current(model: &Model) -> (Option<usize>, Option<usize>, String) {
    // The current owner phase supersedes retained snapshots of earlier work.
    // Keep those snapshots for their independent failure/lifetime ownership.
    if model.ready || model.startup_active {
        return (
            Some(model.startup.1),
            (model.ready || model.startup.2 > 0).then_some(model.startup.2),
            if model.ready {
                "Desktop: starting game".into()
            } else {
                format!("Desktop: {}", model.startup.0.to_ascii_lowercase())
            },
        );
    }
    if model.remote_requested {
        let phase = model.remote.map_or("connecting", |remote| remote.phase);
        let mut detail = format!("Server: {}", phase.to_ascii_lowercase());
        if let Some(cap) = model.cpu_limit {
            detail.push_str(&format!(", CPU limit {cap}%"));
        }
        if let Some(hybrid) = &model.hybrid {
            detail.push_str(&format!(
                ", {} received / {} claimed",
                hybrid.remote_done, hybrid.remote_total
            ));
        }
        return (None, None, detail);
    }
    if let Some(jobs) = &model.graphics {
        let jobs = jobs.snapshot();
        if jobs.completed < jobs.total {
            return batch("graphics shaders", jobs);
        }
    }
    let source = model
        .hybrid
        .as_ref()
        .map(|h| &h.local)
        .or(model.sources.as_ref());
    if let Some(source) = source {
        if let Some(jobs) = &source.jobs {
            let jobs = jobs.snapshot();
            if jobs.completed < jobs.total {
                return batch("compute shaders", jobs);
            }
        }
        let done = source.examined + source.typed_done;
        let total = source.total + source.typed_total;
        if done < total {
            return (
                Some(done),
                Some(total),
                "Desktop: checking compute shaders".into(),
            );
        }
    }
    if let Some(driver) = model.driver {
        let mut detail = format!("Desktop GPU: {} pipelines installed", driver.ready);
        if let Some(jobs) = model.driver_jobs {
            detail.push_str(&format!(
                ", {} running, {} queued",
                jobs.running, jobs.queued
            ));
        }
        if driver.backpressured {
            detail.push_str(", waiting for capacity");
        }
        // Accepted inputs grow until the CPU producers close the driver stream.
        return (
            Some(driver.ready),
            (!driver.receiving).then_some(driver.accepted),
            detail,
        );
    }
    let phase = model.startup.0.to_ascii_lowercase();
    (
        Some(model.startup.1),
        (model.startup.2 > 0).then_some(model.startup.2),
        format!("Desktop: {phase}"),
    )
}

fn batch(label: &str, jobs: Jobs) -> (Option<usize>, Option<usize>, String) {
    let mut detail = format!("Desktop: {label}, {} running", jobs.running);
    if jobs.credit_wait > 0 {
        detail.push_str(&format!(", {} waiting for memory", jobs.credit_wait));
    } else if jobs.validating > 0 {
        detail.push_str(&format!(", {} validating", jobs.validating));
    } else if jobs.checking > 0 {
        detail.push_str(&format!(", {} checking cache", jobs.checking));
    }
    (Some(jobs.completed), Some(jobs.total), detail)
}
