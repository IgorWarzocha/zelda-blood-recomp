//! Unproven, opt-in scene read-ahead using the OS page cache, not a resource cache.

use std::collections::BTreeSet;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use super::{RomFs, overlay, scene::Scene};

const MAX_BYTES: u64 = 256 * 1024 * 1024;
const MAX_FILES: usize = 8192;

#[derive(Debug)]
pub(super) struct State {
    enabled: bool,
    profile: bool,
    sender: Option<mpsc::SyncSender<Job>>,
    last: Option<String>,
    stats: Mutex<Stats>,
}

#[derive(Debug)]
struct Job {
    image: File,
    scene: String,
    ranges: Vec<(u64, u64)>,
    skipped_overlays: usize,
    bounded: bool,
}

#[derive(Debug)]
struct Stats {
    reads: u64,
    bytes: u64,
    nanos: u128,
    max_nanos: u128,
    last: Instant,
}

impl Default for State {
    fn default() -> Self {
        let enabled = std::env::var_os("ZELDA_SCENE_PREFETCH").is_some_and(|v| v == "1");
        let profile = enabled || std::env::var_os("ZELDA_ROMFS_PROFILE").is_some_and(|v| v == "1");
        if profile {
            eprintln!(
                "romfs: read profiling enabled; scene_prefetch={} experimental=unproven cap_bytes={MAX_BYTES} workers=1 queued=1 overlays=skip",
                enabled
            );
        }
        Self {
            enabled,
            profile,
            sender: None,
            last: None,
            stats: Mutex::new(Stats {
                reads: 0,
                bytes: 0,
                nanos: 0,
                max_nanos: 0,
                last: Instant::now(),
            }),
        }
    }
}

impl State {
    pub fn started(&self) -> Option<Instant> {
        self.profile.then(Instant::now)
    }

    pub fn read_done(&self, started: Option<Instant>, bytes: usize, failed: bool) {
        let Some(started) = started else {
            return;
        };
        let Ok(mut stats) = self.stats.lock() else {
            return;
        };
        let nanos = started.elapsed().as_nanos();
        stats.reads += 1;
        stats.bytes += bytes as u64;
        stats.nanos += nanos;
        stats.max_nanos = stats.max_nanos.max(nanos);
        if failed || stats.last.elapsed() >= Duration::from_secs(1) {
            stats.report(if failed { "error" } else { "interval" });
            stats.last = Instant::now();
        }
    }

    fn enqueue(&mut self, job: Job) -> bool {
        if self.sender.is_none() {
            let (sender, receiver) = mpsc::sync_channel::<Job>(1);
            match std::thread::Builder::new()
                .name("romfs-prefetch".into())
                .spawn(move || {
                    while let Ok(job) = receiver.recv() {
                        advise(job);
                    }
                }) {
                Ok(_) => self.sender = Some(sender),
                Err(err) => {
                    eprintln!("romfs.prefetch unavailable: worker: {err}");
                    self.enabled = false;
                    return false;
                }
            }
        }
        let scene = job.scene.clone();
        match self.sender.as_ref().unwrap().try_send(job) {
            Ok(()) => true,
            Err(err) => {
                eprintln!("romfs.prefetch skipped scene={scene} queue={err}");
                false
            }
        }
    }
}

impl Stats {
    fn report(&self, reason: &str) {
        eprintln!(
            "romfs.read reason={reason} calls={} bytes={} pread_ms={:.3} max_pread_ms={:.3} totals=cumulative excludes=guest-decompress/staging-copy/lock-wait",
            self.reads,
            self.bytes,
            self.nanos as f64 / 1e6,
            self.max_nanos as f64 / 1e6
        );
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if self.profile {
            if let Ok(stats) = self.stats.lock() {
                stats.report("drop");
            }
        }
    }
}

impl RomFs {
    pub(super) fn prefetch_scene(&mut self, opened: &str) {
        if !self.prefetch.enabled {
            return;
        }
        // Parameter files may be inspected for neighboring scenes without
        // loading them. Trigger only when the guest actually opens scene data.
        let Some(banc) = opened.strip_prefix("Banc/") else {
            return;
        };
        let Some(file) = banc.rsplit('/').next() else {
            return;
        };
        let Some(stem) = file
            .strip_suffix("_Dynamic.bcett.byml.zs")
            .or_else(|| file.strip_suffix("_Static.bcett.byml.zs"))
        else {
            return;
        };
        let path = format!("Banc/GameBancParam/{stem}.game__banc__GameBancParam.bgyml");
        if self.prefetch.last.as_deref() == Some(&path) {
            return;
        }
        let Some(located) = self.locate(&path) else {
            eprintln!("romfs.prefetch skipped banc={opened} reason=no-scene-metadata");
            return;
        };
        let size = located.size;
        if size == 0 || size > 65536 {
            eprintln!("romfs.prefetch skipped metadata={path} reason=size bytes={size}");
            return;
        }
        let Some(index) = self.index.as_ref() else {
            return;
        };
        let Some(image) = self.image.as_ref() else {
            return;
        };
        let metadata_overlay = match super::handles::open_overlay(located.overlay) {
            Ok(file) => file,
            Err(err) => {
                eprintln!("romfs.prefetch skipped metadata={path} reason=overlay error={err:?}");
                return;
            }
        };
        let file = metadata_overlay.as_ref().unwrap_or(image);
        let offset = if metadata_overlay.is_some() {
            0
        } else {
            located.base
        };
        let mut bytes = vec![0; size as usize];
        if let Err(err) = file.read_exact_at(&mut bytes, offset) {
            eprintln!("romfs.prefetch skipped metadata={path} reason=read error={err}");
            return;
        }
        let Some(scene) = Scene::parse(&path, &bytes) else {
            eprintln!("romfs.prefetch skipped metadata={path} reason=unsupported-BYML");
            return;
        };
        let mut selected = BTreeSet::new();
        for prefix in &scene.prefixes {
            let mut i = index.lower(prefix.as_bytes());
            while i < index.file_count() && index.name(i).starts_with(prefix.as_bytes()) {
                if selected.len() >= MAX_FILES {
                    break;
                }
                if let Ok(name) = std::str::from_utf8(index.name(i)) {
                    if scene.accepts(name) {
                        selected.insert(i);
                    }
                }
                i += 1;
            }
        }
        if selected.len() < MAX_FILES {
            if let Some(terrain) = &scene.terrain {
                if let Some(i) = index.find(&format!("TerrainArc/{terrain}.tscb")) {
                    selected.insert(i);
                }
            }
        }
        let mut ranges = Vec::new();
        let mut total = 0;
        let mut skipped_overlays = 0;
        let mut bounded = selected.len() >= MAX_FILES;
        for i in selected {
            // A hint must not bypass an overlay. Skip it rather than opening
            // unverified replacement bytes or warming the obsolete base range.
            if overlay::slot(&self.overlays, i).is_some() {
                skipped_overlays += 1;
                continue;
            }
            let row = index.row(i);
            if row.size > MAX_BYTES - total {
                bounded = true;
                continue;
            }
            ranges.push((row.offset, row.size));
            total += row.size;
        }
        ranges.sort_unstable();
        match image.try_clone() {
            Ok(image) => {
                if self.prefetch.enqueue(Job {
                    image,
                    scene: scene.name,
                    ranges,
                    skipped_overlays,
                    bounded,
                }) {
                    self.prefetch.last = Some(path);
                }
            }
            Err(err) => {
                eprintln!("romfs.prefetch skipped metadata={path} reason=clone error={err}")
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn advise(job: Job) {
    let started = Instant::now();
    let mut bytes = 0u64;
    let mut errors = 0;
    for &(offset, len) in &job.ranges {
        // Small hints keep any single kernel request bounded. WILLNEED is an
        // advisory async request: issued bytes do NOT establish resident bytes.
        for step in (0..len).step_by(4 * 1024 * 1024) {
            let take = (len - step).min(4 * 1024 * 1024);
            let Some(at) = offset.checked_add(step) else {
                errors += 1;
                continue;
            };
            if platform::fs::advise_willneed(&job.image, at, take).is_ok() {
                bytes += take;
            } else {
                errors += 1;
            }
        }
    }
    eprintln!(
        "romfs.prefetch experimental=unproven scene={} files={} issued_bytes={bytes} errors={errors} skipped_overlays={} bounded={} advise_ms={:.3} resident_bytes=unknown",
        job.scene,
        job.ranges.len(),
        job.skipped_overlays,
        job.bounded,
        started.elapsed().as_secs_f64() * 1000.0
    );
}

#[cfg(not(target_os = "linux"))]
fn advise(job: Job) {
    eprintln!("romfs.prefetch unsupported platform scene={}", job.scene);
}
