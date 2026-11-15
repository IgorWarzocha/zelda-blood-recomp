//! A CPU supervisor waits without owning replay or inventing a failed shader.
use platform::memory::{CompilationPermit, DriverAdmission, IsolatedAdmissionRequest};
use std::{
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{Duration, Instant},
};

pub(super) fn acquire(
    bytes: u64,
    cancel: &AtomicBool,
    pressure: &AtomicU64,
    token: &str,
) -> Result<CompilationPermit, String> {
    let mut request = IsolatedAdmissionRequest::new(bytes);
    let started = Instant::now();
    let mut reported: Option<Instant> = None;
    loop {
        match request.poll(cancel).map_err(|error| error.to_string())? {
            DriverAdmission::Granted(permit) => {
                pressure.store(0, Ordering::Release);
                return Ok(permit);
            }
            DriverAdmission::Waiting(wait) => {
                pressure.store(wait.required_bytes(), Ordering::Release);
                if reported.is_none_or(|last| last.elapsed() >= Duration::from_secs(5)) {
                    eprintln!(
                        "nvn: live CPU credit wait token={token} elapsed_ms={} {wait:?}; retained exact request, no child started, no shader failure cached",
                        started.elapsed().as_millis()
                    );
                    reported = Some(Instant::now());
                }
                // The owned supervisor is outside the renderer. Its unchanged
                // consumer remains parked while real prefix retirement and
                // owner reclamation can release memory; cancellation is polled.
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}
