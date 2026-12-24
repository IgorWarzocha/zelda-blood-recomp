//! shader-corpus <native-source-dir> <out-dir> [shards]
//!
//! Compiles every retained original shader with the specializations production
//! uses, plus the observed graphics requests, and records Rust's fingerprint for
//! each. `ampere-scan verify <shard>` recompiles them in Blood and compares.
//! The output holds game shaders: keep it under a temporary or ignored path.
//!
//! Shard: records of six little-endian u32 (control, code, task presence, task
//! control length, variant count, 1 for a request's source), the 32-byte digest it
//! is stored under, the three byte strings, then
//! per variant a u32 length, the encoded specialization, Rust's 32-byte
//! fingerprint (all zero when Rust refuses the shader) and its artifact key.
//! A u32 length and a line of source facts close the record.
use shader::native::{
    ColdRequest, FmaFeatures, GraphicsRequest, NativeDeviceSpecialization, Source, Specialization,
    Stage, archive_shader_fixed, compilation_identity, has_vertex_sampled_slot_split,
};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Nanoseconds spent inside the Rust compiler, the like-for-like cost of `verify`.
static COMPILING: AtomicU64 = AtomicU64::new(0);

const SAMPLED_LIMIT: u32 = 8_388_606;

/// The desktop's preparation target (`native-preparation-target.tsv`).
fn device(stage: Stage) -> NativeDeviceSpecialization {
    let wide = matches!(
        stage,
        Stage::Vertex | Stage::TessControl | Stage::TessEval | Stage::Geometry
    );
    NativeDeviceSpecialization {
        sampled_limit: SAMPLED_LIMIT,
        subgroup_size: if wide { 64 } else { 32 },
        cooperative_matrix: true,
        vulkan_memory_model: true,
        preserved_float16: true,
        shader_fma: FmaFeatures {
            float16: true,
            float32: true,
        },
        denorm_flush_32: true,
        dynamic_texture_offsets: true,
        canonical_vertex_inputs: true,
    }
}

fn variants(source: &Source) -> Vec<Specialization> {
    let (Ok(info), Ok(analysis)) = (source.info(), source.analysis()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let base = archive_shader_fixed(&analysis, SAMPLED_LIMIT)
        .ok()
        .flatten()
        .unwrap_or_default();
    if let Ok(production) = device(info.stage).project(source, base.clone()) {
        if info.stage == Stage::Fragment {
            out.push(Specialization {
                alpha_test: true,
                ..production.clone()
            });
        }
        out.push(Specialization {
            fault_reporting: true,
            ..production.clone()
        });
        out.push(production);
    }
    // The least capable device: every guard and fallback stays in the shader.
    let plain = NativeDeviceSpecialization {
        subgroup_size: 64,
        cooperative_matrix: false,
        vulkan_memory_model: false,
        preserved_float16: false,
        shader_fma: FmaFeatures::default(),
        denorm_flush_32: false,
        ..device(info.stage)
    };
    if let Ok(mut spec) = plain.project(source, base) {
        spec.readonly_constant_banks = 0;
        spec.qualified_constant_banks = 0;
        out.push(spec);
    }
    out
}

fn encode(source: &Source, spec: &Specialization) -> Vec<u8> {
    let bytes = ColdRequest::encode(source, spec).expect("encode specialization");
    // Magic, 64-digit compiler identity, ABI word, flag, source identity.
    let identity = 8 + 64 + 4 + 1;
    assert_eq!(bytes[identity..identity + 32], source.identity());
    bytes[identity + 32..].to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Everything preparation asks of a source, in one comparable line.
fn facts(source: &Source, archive: bool) -> String {
    let original = source
        .original_identity()
        .map_or("-".into(), |id| format!("{id:016x}"));
    let scene = source
        .scene_postprocess_stage()
        .ok()
        .flatten()
        .map_or("-".into(), |s| format!("{s:?}"));
    let split = source
        .info()
        .ok()
        .zip(source.analysis().ok())
        .is_some_and(|(info, analysis)| has_vertex_sampled_slot_split(info, &analysis.images));
    let hmma = source.has_compute_hmma().unwrap_or(false);
    format!(
        "{} {original} {scene} split={split} hmma={hmma} archive={archive}",
        hex(&source.identity())
    )
}

fn record(source: &Source, specs: &[Specialization], archive: bool, stored: &[u8; 32]) -> Vec<u8> {
    let task = source.task();
    let task_control = task.map_or(&[][..], |task| task.control());
    let mut out = Vec::new();
    for value in [
        source.control().len() as u32,
        source.code().len() as u32,
        u32::from(task.is_some()),
        task_control.len() as u32,
        specs.len() as u32,
        u32::from(!archive),
    ] {
        out.extend(value.to_le_bytes());
    }
    out.extend(stored);
    out.extend(source.control());
    out.extend(source.code());
    out.extend(task_control);
    for spec in specs {
        let encoded = encode(source, spec);
        out.extend((encoded.len() as u32).to_le_bytes());
        out.extend(encoded);
        let paired = task.map(|task| (task.control(), task.code()));
        let started = std::time::Instant::now();
        let artifact = ampere_spirv::compile(source.control(), source.code(), paired, spec);
        COMPILING.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        out.extend(artifact.map_or([0; 32], |artifact| artifact.fingerprint));
        out.extend(compilation_identity(source, spec).unwrap_or([0; 32]));
    }
    let line = facts(source, archive);
    out.extend((line.len() as u32).to_le_bytes());
    out.extend(line.as_bytes());
    out
}

fn digests(root: &Path) -> Vec<[u8; 32]> {
    let db = rusqlite::Connection::open_with_flags(
        root.join("archive-sources.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open archive sources");
    let mut query = db
        .prepare("select digest from originals order by digest")
        .unwrap();
    let rows = query.query_map([], |row| row.get::<_, Vec<u8>>(0)).unwrap();
    rows.map(|row| row.unwrap().try_into().unwrap()).collect()
}

fn requests(root: &Path) -> Vec<[u8; 32]> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(root.join("native-graphics-requests"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name().into_string().unwrap_or_default();
        let hex = name.trim_end_matches(".request");
        let bytes: Option<Vec<u8>> = (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok())
            .collect();
        out.extend(bytes.and_then(|bytes| <[u8; 32]>::try_from(bytes).ok()));
    }
    out.sort_unstable();
    out
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let root = args.next().expect("native source directory");
    let out = args.next().expect("output directory");
    let shards: usize = args
        .next()
        .map_or(14, |n| n.to_str().unwrap().parse().unwrap());
    let (root, out) = (Path::new(&root), Path::new(&out));
    std::fs::create_dir_all(out).unwrap();
    let originals = digests(root);
    let observed = requests(root);
    let next = AtomicUsize::new(0);
    let totals = Mutex::new([0usize; 4]);
    std::thread::scope(|scope| {
        for shard in 0..shards {
            let (originals, observed, next, totals) = (&originals, &observed, &next, &totals);
            scope.spawn(move || {
                let file = std::fs::File::create(out.join(format!("{shard:02}.shard"))).unwrap();
                let mut file = std::io::BufWriter::with_capacity(1 << 20, file);
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let (stored, source, specs) = if let Some(digest) = originals.get(at) {
                        let Ok(source) = Source::load_original(root, digest) else {
                            totals.lock().unwrap()[2] += 1;
                            continue;
                        };
                        let specs = variants(&source);
                        (*digest, source, specs)
                    } else if let Some(identity) = observed.get(at - originals.len()) {
                        let loaded = GraphicsRequest::load(root, *identity).and_then(|request| {
                            Ok((request.load_source(root)?, request.specialization))
                        });
                        let Ok((source, spec)) = loaded else {
                            totals.lock().unwrap()[3] += 1;
                            continue;
                        };
                        (source.identity(), source, vec![spec])
                    } else {
                        break;
                    };
                    file.write_all(&record(&source, &specs, at < originals.len(), &stored))
                        .unwrap();
                    let mut totals = totals.lock().unwrap();
                    totals[0] += 1;
                    totals[1] += specs.len();
                }
                file.flush().unwrap();
            });
        }
    });
    let seconds = COMPILING.load(Ordering::Relaxed) as f64 / 1e9;
    println!("{seconds:.1} thread seconds compiling");
    let [sources, compiled, unreadable, stale] = *totals.lock().unwrap();
    println!(
        "{sources} sources, {compiled} compilations, {unreadable} unreadable originals, {stale} stale requests"
    );
}
