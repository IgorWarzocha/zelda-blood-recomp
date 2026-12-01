//! Speculative preparation has one credit owner across all work kinds.
//! Shader upload bytes are exact initialization debt, not a GPU lifetime.
use super::MAX_WORK_JOBS;
use native_vk::graphics::RetainedDevice;
use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

const MAX_UPLOAD_BYTES: u64 = 256 << 20;

pub(super) struct Budget {
    owner: RetainedDevice,
    lanes: usize,
    live: AtomicUsize,
    upload_bytes: AtomicU64,
    job_limit: AtomicUsize,
    upload_limit: AtomicU64,
    attempts: AtomicUsize,
}

impl Budget {
    pub(super) fn new(owner: RetainedDevice, lanes: usize) -> Self {
        Self {
            owner,
            lanes: lanes.clamp(1, MAX_WORK_JOBS),
            live: AtomicUsize::new(0),
            upload_bytes: AtomicU64::new(0),
            job_limit: AtomicUsize::new(MAX_WORK_JOBS),
            upload_limit: AtomicU64::new(MAX_UPLOAD_BYTES),
            attempts: AtomicUsize::new(0),
        }
    }

    fn refresh(&self) {
        let spare = self.owner.runtime_speculation_headroom();
        // CPU worker admission is RAM-bounded, not VRAM-bounded; never collapse
        // speculative CPU job credits to `self.lanes` on advisory VRAM pressure.
        let jobs = MAX_WORK_JOBS;
        // Reserve most of the measured spare for original required work while
        // keeping a small floor so background shader data init stays async.
        let uploads = spare.map_or(MAX_UPLOAD_BYTES, |n| {
            (n / 4).clamp(16 << 20, MAX_UPLOAD_BYTES)
        });
        let old_jobs = self.job_limit.swap(jobs, Ordering::AcqRel);
        let old_uploads = self.upload_limit.swap(uploads, Ordering::AcqRel);
        if old_jobs != jobs || old_uploads != uploads {
            platform::frame_trace::event(
                "nvn_recording_credit_budget",
                format_args!(
                    "edge=limit reserve_spare={spare:?} job_limit={jobs} upload_limit={uploads} live_jobs={} upload_bytes={}",
                    self.live.load(Ordering::Acquire),
                    self.upload_bytes.load(Ordering::Acquire)
                ),
            );
        }
    }

    pub(super) fn acquire(self: &Arc<Self>, bytes: u64) -> Option<Credit> {
        // Most acquisitions remain lock-free. The shared sample itself is
        // rate-limited across NVN, renderer and host submission admission.
        if self
            .attempts
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(64)
        {
            self.refresh();
        }
        let jobs = self.job_limit.load(Ordering::Acquire);
        self.live
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < jobs).then_some(n + 1)
            })
            .ok()?;
        if bytes != 0 {
            let cap = self.upload_limit.load(Ordering::Acquire);
            if self
                .upload_bytes
                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                    n.checked_add(bytes).filter(|&total| total <= cap)
                })
                .is_err()
            {
                self.live.fetch_sub(1, Ordering::Release);
                return None;
            }
        }
        Some(Credit {
            owner: self.clone(),
            bytes,
        })
    }
}

pub(in crate::program) struct Credit {
    owner: Arc<Budget>,
    bytes: u64,
}

impl Drop for Credit {
    fn drop(&mut self) {
        if self.bytes != 0 {
            self.owner
                .upload_bytes
                .fetch_sub(self.bytes, Ordering::Release);
        }
        self.owner.live.fetch_sub(1, Ordering::Release);
    }
}
