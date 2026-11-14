//! Exact cold inputs cross the existing owned preparation session. Only the
//! ordinary checked artifact store crosses back; replay resources stay local.
use super::*;
use std::{fs, io::Read, sync::atomic::Ordering, time::Duration};

pub(super) fn run(
    directory: &Path,
    root: &Path,
    request: &[u8; 32],
    target: CpuPreparationTarget,
    code_bytes: usize,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let root = fs::canonicalize(root).map_err(|e| e.to_string())?;
    let files = n::ColdRequest::native_files(&root, request)?;
    let root_text = root.to_str().ok_or("cold source root is not UTF-8")?;
    if root_text.chars().any(char::is_control) {
        return Err("control character in cold source root".into());
    }
    let mut manifest = format!(
        "root\t{root_text}\nargs\t{}\t{}\t{}\t{}\t{}\nbytes\t{code_bytes}\n",
        target.compute_subgroup_size,
        u8::from(target.dynamic_texture_offsets),
        u8::from(target.cooperative_matrix),
        u8::from(target.preserved_float16),
        u8::from(target.denorm_flush_32),
    );
    for path in files {
        let value = path.to_str().ok_or("cold input path is not UTF-8")?;
        if path.is_absolute() || value.chars().any(char::is_control) {
            return Err("invalid cold input path".into());
        }
        manifest.push_str(&format!("file\t{value}\n"));
    }
    let jobs = directory.join("live-cold");
    fs::create_dir_all(&jobs).map_err(|e| e.to_string())?;
    let token = hex(request);
    let input = jobs.join(format!("{token}.request"));
    let output = jobs.join(format!("{token}.outcome"));
    let cancelled = jobs.join(format!("{token}.cancelled"));
    if cancel.load(Ordering::Acquire) {
        return Err("native CPU preparation cancelled".into());
    }
    n::publish_preparation_record(&input, manifest.as_bytes())?;
    eprintln!(
        "nvn: native CPU remote begin kind=exact token={token} code_bytes={code_bytes}; existing session owns server quota, worker and cancellation"
    );
    let started = std::time::Instant::now();
    loop {
        if cancel.load(Ordering::Acquire) {
            n::publish_preparation_record(&cancelled, b"cancelled\n")?;
            return Err("native CPU remote preparation cancelled; session reaps owned work".into());
        }
        if let Some(reply) = bounded_read(&output)? {
            if let Some(detail) = reply.strip_prefix("failed\t") {
                return Err(format!(
                    "native CPU remote preparation: {}",
                    decode(detail.trim())?
                ));
            }
            let fingerprint = reply
                .strip_prefix("artifact\t")
                .ok_or("invalid remote cold response")?
                .trim();
            if fingerprint.len() != 64 || decode_bytes(fingerprint)?.len() != 32 {
                return Err("invalid remote cold fingerprint".into());
            }
            eprintln!(
                "nvn: native CPU remote end kind=exact token={token} elapsed_ms={}; complete artifact requires local validation",
                started.elapsed().as_millis()
            );
            return Ok(reply);
        }
        if let Some(detail) = bounded_read(&directory.join("failed.txt"))? {
            return Err(format!("native CPU remote session failed: {detail}"));
        }
        if directory.join("cancelled").exists() {
            return Err("native CPU remote session cancelled".into());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn bounded_read(path: &Path) -> Result<Option<String>, String> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("read {}: {error}", path.display())),
    };
    let mut bytes = Vec::new();
    file.take(65537)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 65536 {
        return Err("remote cold response exceeds bound".into());
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|e| e.to_string())
}
