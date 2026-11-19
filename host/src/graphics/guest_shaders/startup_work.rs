//! Sequential startup phases share one desktop CPU budget. Each phase lends
//! bounded immutable work to a pool while its owner services progress.
use super::{BootFault, cold_startup::CancelOnDrop, fault};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

pub(in crate::graphics) fn startup_workers(jobs: usize) -> usize {
    jobs.min(std::thread::available_parallelism().map_or_else(
        |error| {
            eprintln!("native.startup CPU quota unavailable ({error}); using one worker");
            1
        },
        usize::from,
    ))
}

pub(in crate::graphics) fn drive_startup<I: Sync, T: Send, R: Send>(
    jobs: &[I],
    mut fork: impl FnMut() -> T,
    work: impl Fn(&mut T, &I, &AtomicBool) -> R + Sync,
    mut consume: impl FnMut(Option<(usize, R)>) -> Result<(), BootFault>,
) -> Result<(), BootFault> {
    let workers = startup_workers(jobs.len());
    let cancel = AtomicBool::new(false);
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let (out, results) = mpsc::sync_channel(workers);
        let _cancel = CancelOnDrop(&cancel);
        for _ in 0..workers {
            let out = out.clone();
            let (cancel, next, work) = (&cancel, &next, &work);
            let mut worker = fork();
            scope.spawn(move || {
                while !cancel.load(Ordering::Acquire) {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(job) = jobs.get(index) else { break };
                    if out.send((index, work(&mut worker, job, cancel))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(out);
        let mut received = 0;
        while received < jobs.len() {
            match results.recv_timeout(Duration::from_millis(75)) {
                Ok(result) => {
                    received += 1;
                    consume(Some(result))?;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => consume(None)?,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(fault("native startup workers stopped before finishing"));
                }
            }
        }
        Ok(())
    })
}
