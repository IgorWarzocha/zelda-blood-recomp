//! Opt-in real replay observations. Extra GPU input reads require a separate
//! explicit opt-in; raw byte nonzero is not proof of RGB scene content.
mod executor;
mod format;
mod image_read;
mod world;
use super::Error;
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::time::Instant;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};
pub(in crate::native) use world::WorldReadback;

const LIMIT: usize = 512;
const SAMPLE: usize = 256;

pub(super) struct Audit {
    file: Option<File>,
    seen: HashSet<String>,
    records: usize,
    started: Option<Instant>,
    pipeline: u64,
    after_ms: u64,
    read_images: bool,
    selected: bool,
    operation: u64,
    paired_compute: Option<u64>,
    limit: usize,
    trigger: Option<PathBuf>,
    triggered: AtomicBool,
    world: Option<world::World>,
}

impl Audit {
    pub(super) fn needs_individual_draws(&self) -> bool {
        self.file.is_some() || self.world.is_some()
    }

    pub(super) fn from_env() -> Result<Self, Error> {
        let after_ms = unsigned_env("ZELDA_GPU_AUDIT_AFTER_MS", 0)?;
        let limit = unsigned_env("ZELDA_GPU_AUDIT_MAX_RECORDS", LIMIT as u64)?;
        if !(1..=65536).contains(&limit) {
            return Err(Error::Unsupported(
                "GPU audit record limit must be 1..=65536".into(),
            ));
        }
        let limit = limit as usize;
        let trigger = std::env::var_os("ZELDA_GPU_AUDIT_TRIGGER").map(PathBuf::from);
        if let Some(path) = &trigger {
            if path
                .try_exists()
                .map_err(|e| Error::Unsupported(format!("GPU audit trigger: {e}")))?
            {
                return Err(Error::Unsupported("GPU audit trigger must not exist at startup; create it only at the actual desired scene".into()));
            }
        }
        let read_images = match unsigned_env("ZELDA_GPU_AUDIT_READ_IMAGES", 0)? {
            0 => false,
            1 => true,
            _ => {
                return Err(Error::Unsupported(
                    "ZELDA_GPU_AUDIT_READ_IMAGES must be 0 or 1".into(),
                ));
            }
        };
        let world = world::World::from_env(trigger.is_some(), read_images)?;
        if (read_images || after_ms != 0 || trigger.is_some() || limit != LIMIT)
            && std::env::var_os("ZELDA_GPU_AUDIT_PATH").is_none()
        {
            return Err(Error::Unsupported(
                "GPU audit options require ZELDA_GPU_AUDIT_PATH".into(),
            ));
        }
        let file = std::env::var_os("ZELDA_GPU_AUDIT_PATH")
            .map(|path| {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&path)
                    .map_err(|error| {
                        Error::Unsupported(format!("GPU audit create-new {path:?}: {error}"))
                    })
            })
            .transpose()?;
        let started = file.as_ref().map(|_| Instant::now());
        let mut audit = Self {
            file,
            seen: HashSet::new(),
            records: 0,
            started,
            pipeline: 0,
            after_ms,
            read_images,
            selected: false,
            operation: 0,
            paired_compute: None,
            limit,
            trigger,
            triggered: AtomicBool::new(false),
            world,
        };
        if let Some(file) = &mut audit.file {
            writeln!(file,"gpu-audit-v2 max_records={limit} input_prefix_bytes={SAMPLE} after_ms={after_ms} trigger={:?} read_images={read_images} world_boundary={} timing=cpu_wall_not_gpu_timestamp output=existing_readback_only_except_explicit_world_boundary input=opt_in_bound_sampled_views_not_dynamic_access_proof paired_compute_op=attempted_dispatch_ordinal",audit.trigger,audit.world.is_some())
                .map_err(|error|Error::Unsupported(format!("GPU audit header write: {error}")))?;
        }
        Ok(audit)
    }

    pub(super) fn enabled(&self) -> bool {
        self.file.is_some() && self.scene_enabled()
    }

    fn scene_enabled(&self) -> bool {
        self.started
            .is_some_and(|start| start.elapsed().as_millis() >= u128::from(self.after_ms))
            && self.trigger.as_ref().is_none_or(|path| {
                self.triggered.load(Ordering::Relaxed)
                    || if path.is_file() {
                        self.triggered.store(true, Ordering::Relaxed);
                        true
                    } else {
                        false
                    }
            })
    }

    fn line(&mut self, message: String) {
        if !self.enabled() {
            return;
        }
        let Some(file) = &mut self.file else { return };
        let elapsed = self.started.unwrap().elapsed().as_micros();
        let result = if self.records == self.limit {
            writeln!(
                file,
                "t_us={elapsed} TRUNCATED max_records={}; further observations disabled",
                self.limit
            )
        } else {
            writeln!(
                file,
                "t_us={elapsed} op={} paired_compute_op={:?} {message}",
                self.operation, self.paired_compute
            )
        };
        self.records += 1;
        if let Err(error) = result {
            eprintln!("nvn: GPU audit write failed; trace incomplete: {error}");
            self.file = None;
        } else if self.records > self.limit {
            self.file = None;
        }
    }

    fn first(&mut self, key: String) -> bool {
        self.enabled() && self.seen.insert(key)
    }

    pub(super) fn begin(
        &mut self,
        pipeline: u64,
        operation: impl FnOnce() -> String,
    ) -> Option<Instant> {
        self.pipeline = pipeline;
        if self.file.is_some() {
            self.operation = self.operation.saturating_add(1);
        }
        self.selected = false;
        self.paired_compute = None;
        if !self.enabled() || !self.first(format!("operation:{pipeline}")) {
            return None;
        }
        self.line(format!("begin pipeline={pipeline} {}", operation()));
        self.selected = true;
        Some(Instant::now())
    }

    pub(super) fn pair_compute(&mut self, first: bool) {
        self.paired_compute = (first && self.selected && self.read_images && self.enabled())
            .then_some(self.operation);
    }
    pub(super) fn finish_compute(&mut self) {
        self.paired_compute = None;
        self.selected = false;
    }

    pub(super) fn phase(&mut self, start: Option<Instant>, phase: &str, ok: bool) {
        if self.enabled() {
            if let Some(start) = start {
                self.line(format!(
                    "phase pipeline={} name={phase} elapsed_us={} ok={ok}",
                    self.pipeline,
                    start.elapsed().as_micros()
                ));
            }
        }
    }

    pub(super) fn bindings(
        &mut self,
        buffers: &[vk::BufferBinding],
        images: &[vk::graphics::ImageBinding],
    ) {
        if !self.enabled() || !self.first(format!("bindings:{}", self.pipeline)) {
            return;
        }
        for buffer in buffers {
            if !self.enabled() {
                break;
            }
            self.line(format!(
                "buffer pipeline={} binding={} element={} gpu={} offset={:#x} size={:#x}",
                self.pipeline,
                buffer.binding,
                buffer.element,
                buffer.buffer,
                buffer.offset,
                buffer.size
            ));
        }
        for image in images {
            if !self.enabled() {
                break;
            }
            self.line(format!(
                "image-binding pipeline={} binding={} element={} view={:?} sampler={:?}",
                self.pipeline, image.binding, image.element, image.view, image.sampler
            ));
        }
    }

    pub(super) fn readback_start(&self) -> Option<Instant> {
        self.enabled().then(Instant::now)
    }

    pub(super) fn texture_output(
        &mut self,
        serial: u64,
        gpu: u64,
        format: vk::graphics::api::Format,
        extent: [u32; 3],
        level: u32,
        layer: u32,
        aspect: &str,
        bytes: &[u8],
        start: Option<Instant>,
    ) {
        if !self.enabled()
            || (self.read_images && !self.selected)
            || !self.first(format!(
                "out:{}:{gpu}:{level}:{layer}:{aspect}",
                self.pipeline
            ))
        {
            return;
        }
        let stats_start = Instant::now();
        let nonzero = bytes.iter().filter(|&&b| b != 0).count();
        let min = bytes.iter().min().copied();
        let max = bytes.iter().max().copied();
        use vk::graphics::api::Format as F;
        let rgba8 =
            aspect == "color-or-depth" && matches!(format, F::R8G8B8A8_UNORM | F::R8G8B8A8_SRGB);
        let rgb = if rgba8 {
            let mut nonzero = 0usize;
            let mut min = 255u8;
            let mut max = 0u8;
            for pixel in bytes.chunks_exact(4) {
                for &byte in &pixel[..3] {
                    nonzero += usize::from(byte != 0);
                    min = min.min(byte);
                    max = max.max(byte);
                }
            }
            format!(" rgba8_rgb_nonzero={nonzero} rgb_min={min} rgb_max={max}")
        } else {
            String::new()
        };
        let float = format::sample_stats(format, bytes);
        self.line(format!("texture-output pipeline={} serial={serial} gpu={gpu} vk_format={format:?} extent={extent:?} level={level} layer={layer} aspect={aspect} bytes={} raw_nonzero={nonzero} raw_min={min:?} raw_max={max:?} readback_us={:?} stats_us={}{}{}", self.pipeline, bytes.len(), start.map(|s| stats_start.duration_since(s).as_micros()), stats_start.elapsed().as_micros(), rgb,float));
    }
}

fn unsigned_env(name: &str, default: u64) -> Result<u64, Error> {
    match std::env::var_os(name) {
        None => Ok(default),
        Some(value) => value
            .to_str()
            .and_then(|text| text.parse().ok())
            .ok_or_else(|| Error::Unsupported(format!("{name} must be an unsigned integer"))),
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}
