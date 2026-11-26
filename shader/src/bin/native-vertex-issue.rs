//! Offline census of real accepted vertex stages, without a compiler policy change.
use ampere_spirv::{sha256, sha256_parts};
use shader::native::{ABI_VERSION, GraphicsRequest, Source, Stage};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufRead, BufReader, Read},
    path::Path,
};

type Failure = Box<dyn std::error::Error>;

fn main() {
    if let Err(error) = run() {
        eprintln!("native-vertex-issue: {error}");
        std::process::exit(1);
    }
}

#[derive(Default)]
struct Counts {
    issued: u64,
    gated: u64,
}

fn run() -> Result<(), Failure> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (root, trace, capture) = match args.as_slice() {
        [root, trace] => (root, trace, None),
        [root, trace, capture] => (root, trace, Some(Path::new(capture))),
        _ => return Err("usage: native-vertex-issue NATIVE_SOURCE_ROOT FRAME_CAUSAL.tsv [SELECTED_PIPELINE_CAPTURE_DIR]".into()),
    };
    let root = Path::new(root);
    let mut products = BTreeMap::<(u32, String, String), Counts>::new();
    let (mut unidentified, mut clipped, mut total) = (0u64, 0u64, 0u64);
    for row in BufReader::new(File::open(trace)?).lines() {
        let row = row?;
        let mut columns = row.splitn(4, '\t');
        if columns.nth(2) != Some("nvn_vertex_issue") {
            continue;
        }
        let fields: BTreeMap<_, _> = columns
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .filter_map(|field| field.split_once('='))
            .collect();
        if fields.get("clipped") == Some(&"true") {
            clipped += 1;
            continue;
        }
        let issued = fields
            .get("issued")
            .ok_or("missing issued count")?
            .parse::<u64>()?;
        let gated = fields
            .get("gated")
            .ok_or("missing gated count")?
            .parse::<u64>()?;
        if gated > issued {
            return Err("invalid gated count".into());
        }
        total += issued;
        let stage = fields.get("stages").and_then(|stages| {
            stages
                .split(',')
                .find_map(|stage| stage.strip_prefix("vertex:"))
        });
        let (Some(recipe), Some(artifact)) = (fields.get("recipe"), stage) else {
            unidentified += issued;
            continue;
        };
        if !valid_hex(recipe) || !valid_hex(artifact) {
            return Err("invalid accepted product identity".into());
        }
        let pid = fields
            .get("pid")
            .ok_or("missing issue PID")?
            .parse::<u32>()?;
        let key = (pid, (*recipe).to_owned(), artifact.to_owned());
        if products.len() == 16_384 && !products.contains_key(&key) {
            return Err("accepted product census exceeds report bound".into());
        }
        let counts = products.entry(key).or_default();
        counts.issued += issued;
        counts.gated += gated;
    }
    if total == 0 {
        return Err("no accepted vertex issue rows in this trace".into());
    }
    let mut source_census = BTreeMap::<[u8; 32], Option<Sites>>::new();
    let (mut joined, mut candidate, mut unknown) = (0, 0, 0);
    println!(
        "pid\trecipe\tartifact\tsource\tissued\tgated\tr2ur_pc:guard\tglobal_before_first\tcaptured_broadcast_first/ballot/shuffle"
    );
    for ((pid, recipe, artifact), counts) in &products {
        let source = match recipe_vertex(root, recipe) {
            Ok(source) => source,
            Err(error) => {
                unknown += counts.issued;
                eprintln!(
                    "unjoined recipe={recipe} artifact={artifact} issued={}: {error}",
                    counts.issued
                );
                continue;
            }
        };
        let identity = source.identity();
        let sites = source_census
            .entry(identity)
            .or_insert_with(|| source_sites(&source));
        let Some(sites) = sites else {
            unknown += counts.issued;
            continue;
        };
        joined += counts.issued;
        if sites.r2ur.is_empty() {
            continue;
        }
        candidate += counts.issued;
        let pc = sites
            .r2ur
            .iter()
            .map(|(pc, guard)| format!("{pc:08x}:{guard:x}"))
            .collect::<Vec<_>>()
            .join(",");
        let subgroup = match capture
            .map(|dir| captured_subgroup(dir, recipe, artifact))
            .transpose()?
        {
            Some(Some([broadcast, ballot, shuffle])) => format!("{broadcast}/{ballot}/{shuffle}"),
            _ => "not_captured".into(),
        };
        println!(
            "{pid}\t{recipe}\t{artifact}\t{}\t{}\t{}\t{pc}\t{}\t{subgroup}",
            hex(&identity),
            counts.issued,
            counts.gated,
            sites.global_before_first
        );
    }
    eprintln!(
        "accepted={total} joined={joined} with_original_r2ur={candidate} missing_metadata={unidentified} unjoined={unknown} clipped_batches={clipped}; counts are recorded draw packets, not predicate outcomes or dynamically executed sites; check the input trace drop count"
    );
    Ok(())
}

fn recipe_vertex(root: &Path, recipe: &str) -> Result<Source, Failure> {
    let native = root
        .join("nvn-device-graphics")
        .join(format!("native-{recipe}.pipeline"));
    let archive = root
        .join("native-graphics-pipelines")
        .join(format!("{recipe}.pipeline"));
    let record = match bounded(&native, 16_384) {
        Ok(record) => record,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => bounded(&archive, 16_384)?,
        Err(error) => return Err(error.into()),
    };
    let payload = record.get(40..).ok_or("short recipe")?;
    let digest = sha256(payload);
    if &record[8..40] != digest.as_slice()
        || hex(&digest) != recipe
        || ![b"NVNGPS01", b"NVNGPS02", b"NVNGPS03", b"NVNGPS04"]
            .iter()
            .any(|magic| record.starts_with(magic.as_slice()))
    {
        return Err("recipe header or checksum mismatch".into());
    }
    let count = word(payload, 0).ok_or("missing request count")? as usize;
    let entries = payload
        .get(4..4 + count.min(3) * 32)
        .ok_or("truncated requests")?;
    if !(1..=3).contains(&count) {
        return Err("unsupported recipe stage count".into());
    }
    let mut vertex = None;
    for key in entries.chunks_exact(32) {
        let request = GraphicsRequest::load(root, key.try_into()?)?;
        let source = request.load_source(root)?;
        if source.info()?.stage == Stage::Vertex && vertex.replace(source).is_some() {
            return Err("ambiguous vertex stage".into());
        }
    }
    vertex.ok_or_else(|| "no original vertex source".into())
}

struct Sites {
    r2ur: Vec<(usize, u32)>,
    global_before_first: bool,
}

fn source_sites(source: &Source) -> Option<Sites> {
    // After the native vertex header, PCs index 16-byte Ampere instructions,
    // ending at the control record's code length (not the constant payload).
    let length = word(source.control(), 0x38)? as usize;
    let code = source.code().get(0x80..length)?;
    if !code.len().is_multiple_of(16) {
        return None;
    }
    let mut sites = Sites {
        r2ur: Vec::new(),
        global_before_first: false,
    };
    for (index, raw) in code.chunks_exact(16).enumerate() {
        let first = word(raw, 0)?;
        match first & 0xfff {
            0x3c2 => sites.r2ur.push((index * 16, (first >> 12) & 15)),
            0x381 | 0x981 if sites.r2ur.is_empty() => sites.global_before_first = true,
            _ => {}
        }
    }
    Some(sites)
}

fn captured_subgroup(
    directory: &Path,
    recipe: &str,
    fingerprint: &str,
) -> Result<Option<[u32; 3]>, Failure> {
    let path = directory.join(format!("native-recipe-{recipe}-stage-1.spv"));
    let spv = match bounded(&path, 64 * 1024 * 1024) {
        Ok(words) => words,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if ![1, ABI_VERSION].into_iter().any(|abi| {
        hex(&sha256_parts([
            spv.as_slice(),
            &abi.to_le_bytes(),
            &(Stage::Vertex.native_index() as u32).to_le_bytes(),
        ])) == fingerprint
    })
    {
        return Err(format!(
            "captured stage does not match accepted fingerprint: {}",
            path.display()
        )
        .into());
    }
    if spv.len() < 20 || word(&spv, 0) != Some(0x0723_0203) {
        return Err("invalid SPIR-V header".into());
    }
    let mut counts = [0; 3];
    let mut at = 20;
    while at < spv.len() {
        let header = word(&spv, at).ok_or("truncated SPIR-V instruction")?;
        let end = at + ((header >> 16) as usize) * 4;
        if end <= at || end > spv.len() {
            return Err("invalid SPIR-V instruction size".into());
        }
        if let Some(index) = [338, 339, 345].iter().position(|&op| header & 0xffff == op) {
            counts[index] += 1;
        }
        at = end;
    }
    Ok(Some(counts))
}

fn valid_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn bounded(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "input exceeds capture bound",
        ));
    }
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
