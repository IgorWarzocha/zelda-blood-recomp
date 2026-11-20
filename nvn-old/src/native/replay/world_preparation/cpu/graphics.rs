//! Offline exact retained graphics, with the same normalisation and worker/store.
use super::*;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Mutex,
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
    pub generic_fingerprint: Option<[u8; 32]>,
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

pub(super) fn inputs(
    root: &Path,
    key: [u8; 32],
    target: CpuPreparationTarget,
    device: Device,
    fault: Option<[u8; 32]>,
) -> Result<(n::GraphicsRequest, n::Source, n::Specialization), String> {
    let request = n::GraphicsRequest::load(root, key)?;
    let source = request.load_source(root)?;
    let stage = source.info().map_err(|e| e.to_string())?.stage;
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
    let subgroup = device.0[slot];
    if subgroup == 0 || !subgroup.is_power_of_two() || subgroup > 128 {
        return Err(format!(
            "execution device has no valid graphics subgroup for {stage:?}"
        ));
    }
    if target.native_exact {
        let spec =
            target.project_native(&source, request.specialization.clone(), subgroup, device.1)?;
        return Ok((request, source, spec));
    }
    let mut spec = request.for_device(
        subgroup,
        target.dynamic_texture_offsets,
        target.cooperative_matrix,
        target.preserved_float16,
        target.denorm_flush_32,
    );
    native_shader::images::graphics_image_counts(stage, &mut spec, device.1);
    spec.fault_capture = fault == Some(source.identity());
    Ok((request, source, spec))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compile(
    root: &Path,
    keys: &[[u8; 32]],
    assigned: &[usize],
    target: CpuPreparationTarget,
    device: Option<Device>,
    fault: Option<[u8; 32]>,
    template: &n::Compiler,
    mut consume: impl FnMut(Event) -> Result<(), Error>,
) -> Result<Vec<n::Compiler>, Error> {
    let mut outcomes = BTreeMap::new();
    let mut compilers = compile_mode(
        root,
        keys,
        assigned,
        target,
        device,
        fault,
        template,
        false,
        |event| {
            match event {
                Event::Ready { index, artifact } => {
                    outcomes.insert(index, Ok(artifact));
                }
                Event::Unavailable { index, detail, .. } => {
                    outcomes.insert(index, Err(detail));
                }
            };
            Ok(())
        },
    )?;
    let eligible: Vec<_> = assigned
        .iter()
        .copied()
        .filter(|i| outcomes.get(i).is_some_and(Result::is_ok))
        .collect();
    compilers.extend(compile_mode(
        root,
        keys,
        &eligible,
        target,
        device,
        fault,
        template,
        true,
        |event| {
            match event {
                Event::Ready { index, artifact } => {
                    let base = outcomes
                        .get_mut(&index)
                        .and_then(|r| r.as_mut().ok())
                        .ok_or(Error::Argument)?;
                    base.generic_fingerprint = Some(artifact.fingerprint);
                    base.files.extend(artifact.files);
                    base.files.sort_by(|a, b| a.0.cmp(&b.0));
                    base.files.dedup();
                }
                Event::Unavailable { index, detail, .. } => {
                    outcomes.insert(index, Err(detail));
                }
            };
            Ok(())
        },
    )?);
    for &index in assigned {
        consume(match outcomes.remove(&index).ok_or(Error::Argument)? {
            Ok(artifact) => Event::Ready { index, artifact },
            Err(detail) => Event::Unavailable {
                index,
                request: keys[index],
                detail,
            },
        })?;
    }
    Ok(compilers)
}

fn variant_inputs(
    root: &Path,
    key: [u8; 32],
    target: CpuPreparationTarget,
    device: Device,
    fault: Option<[u8; 32]>,
    generic: bool,
) -> Result<Option<(n::GraphicsRequest, n::Source, n::Specialization)>, String> {
    let (request, source, mut spec) = inputs(root, key, target, device, fault)?;
    if generic {
        if target.native_exact || device.1 < 4 {
            return Ok(None);
        }
        let analysis = source.analysis().map_err(|e| e.to_string())?;
        if !n::SingleSampledImage::specialize(analysis.as_ref(), &mut spec) {
            return Ok(None);
        }
    }
    Ok(Some((request, source, spec)))
}

#[allow(clippy::too_many_arguments)]
fn compile_mode(
    root: &Path,
    keys: &[[u8; 32]],
    assigned: &[usize],
    target: CpuPreparationTarget,
    device: Option<Device>,
    fault: Option<[u8; 32]>,
    template: &n::Compiler,
    generic: bool,
    mut consume: impl FnMut(Event) -> Result<(), Error>,
) -> Result<Vec<n::Compiler>, Error> {
    let mut groups: BTreeMap<[u8; 32], Vec<usize>> = BTreeMap::new();
    for &index in assigned {
        let key = *keys.get(index).ok_or(Error::Argument)?;
        let Some(device) = device else {
            consume(Event::Unavailable {
                index,
                request: key,
                detail: "missing execution-device graphics subgroup map and sampled-capacity limit"
                    .into(),
            })?;
            continue;
        };
        match variant_inputs(root, key, target, device, fault, generic) {
            Ok(Some((_, source, spec))) => match n::compilation_identity(&source, &spec) {
                Ok(canonical) => groups.entry(canonical).or_default().push(index),
                Err(error) => consume(Event::Unavailable {
                    index,
                    request: key,
                    detail: format!("graphics canonical identity: {error}"),
                })?,
            },
            Ok(None) => (),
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
    let device = device.ok_or(Error::Argument)?;
    let next = AtomicUsize::new(0);
    let cancel = AtomicBool::new(false);
    let claimed = Mutex::new(HashSet::new());
    let (tx, rx) = mpsc::sync_channel(workers * 2);
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..workers {
            let (next, cancel, claimed, groups) = (&next, &cancel, &claimed, &groups);
            let tx = tx.clone();
            let mut compiler = template.fork_worker();
            handles.push(scope.spawn(move || {
                while !cancel.load(Ordering::Acquire) {
                    let Some(group) = groups.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    let result: Result<Vec<(usize, Artifact)>, String> = (|| {
                        let key = keys[group[0]];
                        let (request, source, spec) =
                            variant_inputs(root, key, target, device, fault, generic)?
                                .ok_or("offline graphics variant eligibility changed")?;
                        isolated::graphics(
                            root,
                            &request,
                            source,
                            spec,
                            target,
                            &mut compiler,
                            cancel,
                            claimed,
                        )?;
                        let mut products = Vec::new();
                        for &index in group {
                            let (request, source, spec) =
                                variant_inputs(root, keys[index], target, device, fault, generic)?
                                    .ok_or("offline graphics variant eligibility changed")?;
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
                                    generic_fingerprint: None,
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
    Error::Unsupported(detail.into())
}
