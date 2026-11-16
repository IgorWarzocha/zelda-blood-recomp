//! One predictor/CPU producer, with exact-demand cancellation and no GPU work.
use super::*;
use std::{path::PathBuf, sync::mpsc::Receiver, time::Duration};

struct Finished {
    shared: Arc<Shared>,
    ready: Arc<AtomicBool>,
}

impl Drop for Finished {
    fn drop(&mut self) {
        self.ready.store(true, Ordering::Release);
        if let Ok(mut active) = self.shared.active.lock() {
            *active = None;
        }
    }
}

#[derive(Default)]
struct Counts {
    examined: usize,
    predicted: usize,
    warm: usize,
    compiled: usize,
    deferred: usize,
    failed: usize,
}

pub(super) fn run(
    root: PathBuf,
    receiver: Receiver<Input>,
    shared: Arc<Shared>,
    caps: vk::NativeCapabilities,
    capacity: u32,
    mut compiler: n::Compiler,
) {
    let mut templates = n::ObservedTemplates::default();
    let loaded = (|| -> Result<(), String> {
        let mut sources = std::collections::BTreeMap::new();
        for key in n::GraphicsRequest::inventory(&root)? {
            if shared.stopped() {
                return Ok(());
            }
            let request = n::GraphicsRequest::load(&root, key)?;
            let source = request.load_source(&root)?;
            let mut spec = request.specialization;
            if device(&source, &mut spec, caps, capacity)? {
                let entry = sources
                    .entry(source.identity())
                    .or_insert_with(|| (source, Vec::new()));
                entry.1.push(spec);
            }
        }
        // Decode once per source, consume all its shapes, then release that
        // analysis before moving to the next source. The index retains inputs.
        for (source, specs) in sources.into_values() {
            if shared.stopped() {
                return Ok(());
            }
            for spec in specs {
                templates
                    .observe(&source, &spec)
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    })();
    if let Err(error) = loaded {
        eprintln!("nvn: program prediction unavailable: {error}; exact live preparation retained");
        return;
    }
    eprintln!(
        "nvn: program prediction ready observed_sources={} schemas={} queue={QUEUE} workers=1 candidates_per_source=1; immutable compiler inputs only, exact consumers own readiness",
        templates.sources(),
        templates.schemas()
    );
    let mut counts = Counts::default();
    while !shared.stopped() {
        let input = match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(input) => input,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let source = match input {
            Input::Observed(source, spec) => {
                if let Err(error) = templates.observe(&source, &spec) {
                    eprintln!("nvn: program template observation rejected: {error}");
                }
                continue;
            }
            Input::Source(source) => source,
        };
        counts.examined += 1;
        if shared.demanded.load(Ordering::Acquire) != 0 {
            counts.deferred += 1;
            continue;
        }
        let prediction = (|| -> Result<Option<n::Specialization>, String> {
            let Some(mut spec) = templates.predict(&source).map_err(|e| e.to_string())? else {
                return Ok(None);
            };
            Ok(device(&source, &mut spec, caps, capacity)?.then_some(spec))
        })();
        match prediction {
            Ok(Some(spec)) => {
                counts.predicted += 1;
                let result = prepare(&shared, &source, &spec, &mut compiler);
                match result {
                    Ok(isolated::PredictionOutcome::Warm) => counts.warm += 1,
                    Ok(isolated::PredictionOutcome::Compiled) => counts.compiled += 1,
                    Ok(isolated::PredictionOutcome::Deferred) => counts.deferred += 1,
                    Err(error) => {
                        counts.failed += 1;
                        eprintln!(
                            "nvn: program prediction incomplete source={} detail={error}; exact consumer retains normal compilation and errors",
                            isolated::hex(&source.identity())
                        );
                    }
                }
            }
            Ok(None) => (),
            Err(error) => {
                counts.failed += 1;
                eprintln!(
                    "nvn: program prediction source rejected: {error}; exact live preparation retained"
                );
            }
        }
        if counts.examined.is_power_of_two() {
            report(&shared, &counts, false);
        }
    }
    report(&shared, &counts, true);
}

fn prepare(
    shared: &Arc<Shared>,
    source: &n::Source,
    spec: &n::Specialization,
    compiler: &mut n::Compiler,
) -> Result<isolated::PredictionOutcome, String> {
    let identity = n::compilation_identity(source, spec).map_err(|e| e.to_string())?;
    let cancel = Arc::new(AtomicBool::new(false));
    let ready = Arc::new(AtomicBool::new(false));
    {
        let mut active = shared
            .active
            .lock()
            .map_err(|_| "program prediction poisoned")?;
        if shared.stopped() || shared.demanded.load(Ordering::Acquire) != 0 {
            return Ok(isolated::PredictionOutcome::Deferred);
        }
        *active = Some(Active {
            identity,
            ready: ready.clone(),
            cancel: cancel.clone(),
            claimed: false,
        });
    }
    let _finished = Finished {
        shared: shared.clone(),
        ready,
    };
    isolated::predict(source, spec, compiler, &cancel, &shared.runtime_cancel)
}

fn device(
    source: &n::Source,
    spec: &mut n::Specialization,
    caps: vk::NativeCapabilities,
    capacity: u32,
) -> Result<bool, String> {
    let stage = source.info().map_err(|e| e.to_string())?.stage;
    let flags = native_shader::flags(stage);
    if !matches!(stage, n::Stage::Vertex | n::Stage::Fragment)
        || !caps.shader_stages.contains(flags)
    {
        return Ok(false);
    }
    spec.subgroup_size = if caps.subgroup32_stages.contains(flags) {
        32
    } else {
        caps.subgroup_size
    };
    spec.dynamic_texture_offsets = caps.dynamic_texture_offsets;
    spec.cooperative_matrix = caps.cooperative_matrix;
    spec.preserved_float16 = caps.preserved_float16;
    spec.denorm_flush_32 = caps.denorm_flush_32;
    spec.fault_capture = false;
    native_shader::images::sampled_capacities(&mut spec.images, capacity);
    Ok(true)
}

fn report(shared: &Shared, counts: &Counts, final_report: bool) {
    eprintln!(
        "nvn: program prediction final={final_report} queued={} queue_dropped={} examined={} predicted={} warm={} compiled={} deferred={} failed={} adopted={}; candidate products only, no driver or gameplay readiness",
        shared.queued.load(Ordering::Relaxed),
        shared.dropped.load(Ordering::Relaxed),
        counts.examined,
        counts.predicted,
        counts.warm,
        counts.compiled,
        counts.deferred,
        counts.failed,
        shared.adopted.load(Ordering::Relaxed)
    );
}
