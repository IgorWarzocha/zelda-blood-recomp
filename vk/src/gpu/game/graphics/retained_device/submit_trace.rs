//! Driver-call diagnostics on the original queue owner, only during capture.
use ash::vk;
use platform::frame_trace as trace;

pub(super) struct Probe {
    begin: u64,
    locked: u64,
    returned: u64,
    cpu_begin: Option<[u64; 2]>,
    cpu_delta: Option<[u64; 2]>,
}

impl Probe {
    pub(super) fn begin() -> Option<Self> {
        trace::event_enabled("nvn_queue_submit").then(|| Self {
            begin: trace::now_ns(),
            locked: 0,
            returned: 0,
            cpu_begin: None,
            cpu_delta: None,
        })
    }

    pub(super) fn locked(&mut self) {
        self.locked = trace::now_ns();
        self.cpu_begin = thread_cpu();
    }

    pub(super) fn returned(&mut self) {
        self.returned = trace::now_ns();
        self.cpu_delta = self
            .cpu_begin
            .zip(thread_cpu())
            .and_then(|(before, after)| {
                Some([
                    after[0].checked_sub(before[0])?,
                    after[1].checked_sub(before[1])?,
                ])
            });
    }

    pub(super) fn emit(
        self,
        owner: u64,
        batch: u64,
        infos: &[vk::SubmitInfo2<'_>],
        result: &Result<(), vk::Result>,
    ) {
        let (mut commands, mut waits, mut signals) = (0u64, 0u64, 0u64);
        for info in infos {
            commands += u64::from(info.command_buffer_info_count);
            waits += u64::from(info.wait_semaphore_info_count);
            signals += u64::from(info.signal_semaphore_info_count);
        }
        trace::event(
            "nvn_queue_submit",
            format_args!(
                "owner={owner} batch={batch} before_lock_ns={} locked_ns={} returned_ns={} result={result:?} submit_infos={} commands={commands} waits={waits} signals={signals} driver_user_ns={} driver_kernel_ns={}",
                self.begin,
                self.locked,
                self.returned,
                infos.len(),
                self.cpu_delta.map_or(-1, |cpu| i128::from(cpu[0])),
                self.cpu_delta.map_or(-1, |cpu| i128::from(cpu[1])),
            ),
        );
    }
}

/// Caller CPU charged within this interval, not a driver call-chain verdict.
/// getrusage reports microsecond fields and includes the probe's own cost.
#[cfg(target_os = "linux")]
fn thread_cpu() -> Option<[u64; 2]> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    if unsafe { libc::getrusage(libc::RUSAGE_THREAD, usage.as_mut_ptr()) } != 0 {
        return None;
    }
    let usage = unsafe { usage.assume_init() };
    fn nanos(time: libc::timeval) -> Option<u64> {
        u64::try_from(time.tv_sec)
            .ok()?
            .checked_mul(1_000_000_000)?
            .checked_add(u64::try_from(time.tv_usec).ok()?.checked_mul(1_000)?)
    }
    Some([nanos(usage.ru_utime)?, nanos(usage.ru_stime)?])
}

#[cfg(not(target_os = "linux"))]
fn thread_cpu() -> Option<[u64; 2]> {
    None
}
