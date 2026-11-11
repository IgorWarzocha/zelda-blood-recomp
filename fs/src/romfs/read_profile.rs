//! Opt-in backend read timing, separate from guest staging and decompression.

use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub(super) struct Profile(Option<Mutex<Stats>>);

#[derive(Debug)]
struct Stats {
    reads: u64,
    bytes: u64,
    nanos: u128,
    max_nanos: u128,
    last: Instant,
}

impl Default for Profile {
    fn default() -> Self {
        let enabled = std::env::var_os("ZELDA_ROMFS_PROFILE").is_some_and(|v| v == "1");
        if enabled {
            eprintln!("romfs: read profiling enabled");
        }
        Self(enabled.then(|| {
            Mutex::new(Stats {
                reads: 0,
                bytes: 0,
                nanos: 0,
                max_nanos: 0,
                last: Instant::now(),
            })
        }))
    }
}

impl Profile {
    pub fn started(&self) -> Option<Instant> {
        self.0.as_ref().map(|_| Instant::now())
    }

    pub fn read_done(&self, started: Option<Instant>, bytes: usize, failed: bool) {
        let (Some(started), Some(stats)) = (started, &self.0) else {
            return;
        };
        let nanos = started.elapsed().as_nanos();
        let Ok(mut stats) = stats.lock() else {
            return;
        };
        stats.reads += 1;
        stats.bytes += bytes as u64;
        stats.nanos += nanos;
        stats.max_nanos = stats.max_nanos.max(nanos);
        if failed || stats.last.elapsed() >= Duration::from_secs(1) {
            stats.report(if failed { "error" } else { "interval" });
            stats.last = Instant::now();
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

impl Drop for Profile {
    fn drop(&mut self) {
        if let Some(stats) = &self.0 {
            if let Ok(stats) = stats.lock() {
                stats.report("drop");
            }
        }
    }
}
