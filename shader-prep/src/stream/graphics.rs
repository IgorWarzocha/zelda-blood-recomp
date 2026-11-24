//! Offline exact retained graphics, with the same normalisation and worker/store.
use super::*;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
};

pub(super) type Device = ([u32; 8], u32);

pub(super) struct Artifact {
    pub request: [u8; 32],
    pub source: [u8; 32],
    pub originals: Vec<[u8; 32]>,
    pub fingerprint: [u8; 32],
    pub files: Vec<(PathBuf, [u8; 32])>,
}

pub(super) enum Event {
    Ready {
        index: usize,
        artifact: Artifact,
    },
    Unavailable {
        index: usize,
        request: [u8; 32],
        detail: String,
    },
}

pub(super) fn inventory(root: &Path, compiler: &mut n::Compiler) -> Result<Vec<[u8; 32]>, Error> {
    compiler
        .recover_graphics_requests()
        .map_err(|e| fail(e.to_string()))?;
    n::GraphicsRequest::inventory(root).map_err(fail)
}

/// Replay named checked live requests through the existing device projection,
/// supervised producer and typed store. Do not discover or prepare an archive.
pub(crate) fn prepare_selected(
    root: &Path,
    keys: &[String],
    target: CpuPreparationTarget,
    device: Device,
) -> Result<(), Error> {
    if !root.is_absolute()
        || root.file_name().is_none_or(|name| name != "native-source")
        || root.canonicalize().map_err(|e| e.to_string())? != root
    {
        return Err("source_root must name the canonical native-source directory".into());
    }
    let mut compiler = n::Compiler::default();
    compiler.set_directory(root);
    let mut compiler = compiler.fork_worker();
    let cancel = AtomicBool::new(false);
    for key in keys {
        if key.len() != 64 || !key.is_ascii() {
            return Err("graphics request identity width".into());
        }
        let mut id = [0; 32];
        for (index, byte) in id.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&key[index * 2..index * 2 + 2], 16)
                .map_err(|_| "graphics request identity encoding")?;
        }
        let (request, source, spec) = inputs(root, id, target, device)?;
        let source_id = source.identity();
        let executable = n::compilation_identity(&source, &spec).map_err(|e| e.to_string())?;
        isolated::graphics(
            root,
            &request,
            source,
            spec.clone(),
            target,
            &mut compiler,
            &cancel,
        )?;
        let source = request.load_source(root)?;
        let artifact = compiler
            .load_prepared(&source, &spec)
            .map_err(|e| e.to_string())?
            .ok_or("selected graphics artifact missing after preparation")?;
        let (_, record) = compiler
            .prepared_record(&source, &spec)
            .map_err(|e| e.to_string())?;
        println!(
            "graphics\t{key}\t{}\t{}\t{}\t{}",
            hex(&source_id),
            hex(&executable),
            hex(&record),
            hex(&artifact.fingerprint)
        );
    }
    Ok(())
}

pub(super) fn inputs(
    root: &Path,
    key: [u8; 32],
    target: CpuPreparationTarget,
    device: Device,
) -> Result<(n::GraphicsRequest, n::Source, n::Specialization), String> {
    let request = n::GraphicsRequest::load(root, key)?;
    let source = request.load_source(root)?;
    let info = source.info().map_err(|e| e.to_string())?;
    let stage = info.stage;
    let slot = match stage {
        n::Stage::Vertex => 0,
        n::Stage::TessControl => 1,
        n::Stage::TessEval => 2,
        n::Stage::Geometry => 3,
        n::Stage::Fragment => 4,
        n::Stage::Compute => return Err("compute source in graphics request".into()),
        n::Stage::Task => 6,
        n::Stage::Mesh => 7,
    };
    let nominal = device.0[slot];
    let subgroup = if matches!(stage, n::Stage::Task | n::Stage::Mesh) {
        target.subgroup_for(nominal, info.local_size)
    } else {
        nominal
    };
    if subgroup == 0 || !subgroup.is_power_of_two() || subgroup > 128 {
        return Err(format!(
            "execution device has no valid graphics subgroup for {stage:?}"
        ));
    }
    let spec =
        target.project_native(&source, request.specialization.clone(), subgroup, device.1)?;
    Ok((request, source, spec))
}

pub(super) fn compile(
    root: &Path,
    keys: &[[u8; 32]],
    assigned: &[usize],
    target: CpuPreparationTarget,
    device: Option<Device>,
    template: &n::Compiler,
    mut consume: impl FnMut(Event) -> Result<(), Error>,
) -> Result<Vec<n::Compiler>, Error> {
    let mut groups: BTreeMap<[u8; 32], Vec<usize>> = BTreeMap::new();
    for &index in assigned {
        let key = *keys.get(index).ok_or("missing graphics assignment")?;
        let Some(device) = device else {
            consume(Event::Unavailable {
                index,
                request: key,
                detail: "missing execution-device graphics subgroup map and sampled-capacity limit"
                    .into(),
            })?;
            continue;
        };
        match inputs(root, key, target, device) {
            Ok((_, source, spec)) => match n::compilation_identity(&source, &spec) {
                Ok(canonical) => groups.entry(canonical).or_default().push(index),
                Err(error) => consume(Event::Unavailable {
                    index,
                    request: key,
                    detail: format!("graphics canonical identity: {error}"),
                })?,
            },
            Err(detail) => consume(Event::Unavailable {
                index,
                request: key,
                detail,
            })?,
        }
    }
    let groups: Vec<_> = groups.into_values().collect();
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(12)
        .min(groups.len());
    if workers == 0 {
        return Ok(Vec::new());
    }
    let device = device.ok_or("missing graphics assignment")?;
    let next = AtomicUsize::new(0);
    let cancel = AtomicBool::new(false);
    let (tx, rx) = mpsc::sync_channel(workers * 2);
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..workers {
            let (next, cancel, groups) = (&next, &cancel, &groups);
            let tx = tx.clone();
            let mut compiler = template.fork_worker();
            handles.push(scope.spawn(move || {
                while !cancel.load(Ordering::Acquire) {
                    let Some(group) = groups.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    let result: Result<Vec<(usize, Artifact)>, String> = (|| {
                        let key = keys[group[0]];
                        let (request, source, spec) = inputs(root, key, target, device)?;
                        isolated::graphics(
                            root,
                            &request,
                            source,
                            spec,
                            target,
                            &mut compiler,
                            cancel,
                        )?;
                        let mut products = Vec::new();
                        for &index in group {
                            let (request, source, spec) =
                                inputs(root, keys[index], target, device)?;
                            let artifact = compiler
                                .load_prepared(&source, &spec)
                                .map_err(|e| e.to_string())?
                                .ok_or(
                                    "offline graphics worker returned without checked artifact",
                                )?;
                            let files = compiler
                                .prepared_files(&source, &spec)
                                .map_err(|e| e.to_string())?;
                            let originals = originals(root, &source)?;
                            products.push((
                                index,
                                Artifact {
                                    request: request.identity,
                                    source: source.identity(),
                                    originals,
                                    fingerprint: artifact.fingerprint,
                                    files,
                                },
                            ));
                        }
                        Ok(products)
                    })();
                    if tx.send((group.clone(), result)).is_err() {
                        break;
                    }
                }
                compiler
            }));
        }
        drop(tx);
        let mut failure = None;
        for (group, result) in rx {
            let events = match result {
                Ok(products) => products
                    .into_iter()
                    .map(|(index, artifact)| Event::Ready { index, artifact })
                    .collect(),
                Err(detail) => group
                    .into_iter()
                    .map(|index| Event::Unavailable {
                        index,
                        request: keys[index],
                        detail: detail.clone(),
                    })
                    .collect::<Vec<_>>(),
            };
            for event in events {
                if let Err(error) = consume(event) {
                    failure.get_or_insert(error);
                    cancel.store(true, Ordering::Release);
                }
            }
        }
        let mut compilers = Vec::new();
        for handle in handles {
            match handle.join() {
                Ok(compiler) => compilers.push(compiler),
                Err(_) => {
                    failure.get_or_insert_with(|| fail("offline graphics worker panicked"));
                }
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(compilers)
    })
}

pub(super) fn originals(root: &Path, source: &n::Source) -> Result<Vec<[u8; 32]>, String> {
    n::Source::native_files(root, &source.identity())?
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "source"))
        .map(|p| {
            digest(
                p.file_stem()
                    .and_then(|s| s.to_str())
                    .ok_or("original source name")?,
            )
        })
        .collect()
}

fn digest(text: &str) -> Result<[u8; 32], String> {
    if text.len() != 64 || !text.is_ascii() {
        return Err("original source identity width".into());
    }
    let mut out = [0; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

fn fail(detail: impl Into<String>) -> Error {
    detail.into()
}
