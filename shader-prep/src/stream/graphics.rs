//! Offline exact retained graphics, with the same normalisation and worker/store.
use super::*;
use std::sync::atomic::AtomicBool;

pub(super) type Device = ([u32; 8], u32);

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
    let spec = project(&source, &request, target, device)?;
    Ok((request, source, spec))
}

pub(super) fn project(
    source: &n::Source,
    request: &n::GraphicsRequest,
    target: CpuPreparationTarget,
    device: Device,
) -> Result<n::Specialization, Error> {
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
    target.project_native(source, request.specialization.clone(), subgroup, device.1)
}
