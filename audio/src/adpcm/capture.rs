//! Optional private capture of actual decoder calls and their observed DMA bytes.
mod codec;
use super::Cursor;
use crate::audren::WaveBuffer;
#[cfg(feature = "adpcm-perf")]
pub(super) use codec::decode;
pub(super) use codec::encode;
use std::path::PathBuf;
use std::sync::{
    OnceLock,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(super) struct Case {
    pub before: Cursor,
    pub wave: WaveBuffer,
    pub slot: usize,
    pub index: u64,
    pub extra: u64,
    pub after: Cursor,
    pub output: f32,
}

pub(super) struct Workload {
    pub voice: u32,
    pub source_rate: u32,
    pub output_rate: i32,
    pub frames: usize,
    pub cases: Vec<Case>,
    pub regions: Vec<(u64, Vec<u8>)>,
}

struct Config {
    directory: PathBuf,
    created: Instant,
    delay: Duration,
}
pub(super) struct Trace {
    path: PathBuf,
    pub workload: Workload,
    failed: bool,
}

impl Trace {
    pub fn begin(voice: u32, source_rate: u32, output_rate: i32, frames: usize) -> Option<Self> {
        static CONFIG: OnceLock<Option<Config>> = OnceLock::new();
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let config = CONFIG.get_or_init(|| {
            let directory = PathBuf::from(std::env::var_os("ZELDA_ADPCM_CAPTURE_DIR")?);
            let root = std::env::current_dir().ok()?;
            let directory = if directory.is_absolute() { directory } else { root.join(directory) };
            if directory.components().any(|c| c == std::path::Component::ParentDir)
                || !(directory.starts_with(root.join("build")) || directory.starts_with(root.join("generated"))) {
                eprintln!("audio.adpcm_capture path must be inside private build/ or generated/ under the working directory; capture disabled");
                return None;
            }
            let delay = match std::env::var("ZELDA_ADPCM_CAPTURE_AFTER_MS") {
                Ok(value) => match value.parse::<u64>() { Ok(ms) => ms, Err(_) => { eprintln!("audio.adpcm_capture invalid ZELDA_ADPCM_CAPTURE_AFTER_MS; capture disabled"); return None; } },
                Err(_) => 0,
            };
            eprintln!("audio.adpcm_capture armed directory={} limit=8 delay_from_first_adpcm_ms={delay}; captured game inputs are private", directory.display());
            Some(Config { directory, created: Instant::now(), delay: Duration::from_millis(delay) })
        }).as_ref()?;
        if config.created.elapsed() < config.delay {
            return None;
        }
        let id = COUNT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < 8).then_some(n + 1)
            })
            .ok()?;
        Some(Self {
            path: config
                .directory
                .join(format!("voice-{voice}-tick-{id}.adpcm")),
            workload: Workload {
                voice,
                source_rate,
                output_rate,
                frames,
                cases: Vec::new(),
                regions: Vec::new(),
            },
            failed: false,
        })
    }

    pub fn record(
        &mut self,
        before: Cursor,
        wave: WaveBuffer,
        slot: usize,
        index: u64,
        extra: u64,
        after: Cursor,
        output: Result<f32, crate::Error>,
    ) {
        match output {
            Ok(output) => self.workload.cases.push(Case {
                before,
                wave,
                slot,
                index,
                extra,
                after,
                output,
            }),
            Err(_) => self.failed = true,
        }
    }

    pub fn finish(mut self, regions: Vec<(u64, Vec<u8>)>) {
        if self.failed || self.workload.cases.is_empty() {
            eprintln!(
                "audio.adpcm_capture skipped incomplete/failed real tick path={}",
                self.path.display()
            );
            return;
        }
        self.workload.regions = regions;
        let result = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(self.path.parent().unwrap())?;
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&self.path)?;
            file.write_all(&encode(&self.workload))
        })();
        match result {
            Ok(()) => eprintln!(
                "audio.adpcm_capture saved path={} voice={} actual_calls={} observed_regions={}",
                self.path.display(),
                self.workload.voice,
                self.workload.cases.len(),
                self.workload.regions.len()
            ),
            Err(error) => eprintln!(
                "audio.adpcm_capture failed path={} error={error}",
                self.path.display()
            ),
        }
    }
}
