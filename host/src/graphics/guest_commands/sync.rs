//! A logical fence is published at acceptance, then binds exactly one native
//! receipt at the position where its producer prefix is physically issued.
use super::{BootFault, Call, fault};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone)]
pub(super) struct Issue(Arc<Mutex<Option<Option<nvn::Submission>>>>);

impl Issue {
    pub fn pending() -> Self {
        Self(Arc::new(Mutex::new(None)))
    }
    pub fn issued(receipt: Option<nvn::Submission>) -> Self {
        Self(Arc::new(Mutex::new(Some(receipt))))
    }
    pub fn receipt(&self) -> Result<Option<Option<nvn::Submission>>, BootFault> {
        self.0
            .lock()
            .map(|receipt| receipt.clone())
            .map_err(|_| fault("poisoned NVN issue"))
    }
    pub fn publish(&self, receipt: Option<nvn::Submission>) -> Result<bool, BootFault> {
        let mut issue = self.0.lock().map_err(|_| fault("poisoned NVN issue"))?;
        if issue.is_some() {
            return Err(fault("duplicate native NVN receipt"));
        }
        *issue = Some(receipt);
        // New observers acquire the SDK owner before cloning the issue. With
        // that owner held, an issue with no outside owner cannot have a waiter.
        Ok(Arc::strong_count(&self.0) > 1)
    }
    pub fn defer_issue(&self, call: &mut Call<'_>) -> Result<(), BootFault> {
        let issue = self.clone();
        call.defer_poll(move || Ok(issue.receipt()?.map(|_| None)), None, true)
    }

    pub fn defer_completion(&self, call: &mut Call<'_>) -> Result<(), BootFault> {
        let issue = self.clone();
        call.defer_poll(
            move || {
                let Some(receipt) = issue.receipt()? else {
                    return Ok(None);
                };
                if let Some(receipt) = receipt
                    && !receipt.wait_timeout(u64::MAX).map_err(fault)?
                {
                    return Err(fault("NVN queue finish did not complete"));
                }
                Ok(Some(None))
            },
            None,
            false,
        )
    }
}

#[derive(Default)]
enum Sync {
    #[default]
    Unfenced,
    Fenced(Issue),
    Retired,
}

#[derive(Clone, Default)]
pub(super) struct SyncPoint(Arc<Mutex<Sync>>);

impl SyncPoint {
    pub fn issue(&self) -> Result<Option<Issue>, BootFault> {
        match &*self.0.lock().map_err(|_| fault("poisoned NVN sync"))? {
            Sync::Unfenced => Ok(None),
            Sync::Fenced(issue) => Ok(Some(issue.clone())),
            Sync::Retired => Err(fault("NVN command refers to a finalized sync")),
        }
    }
    pub fn fence(&self, issue: Issue) -> Result<(), BootFault> {
        let mut sync = self.0.lock().map_err(|_| fault("poisoned NVN sync"))?;
        if matches!(*sync, Sync::Retired) {
            return Err(fault("NVN command fences a finalized sync"));
        }
        *sync = Sync::Fenced(issue);
        Ok(())
    }
    pub fn retire(&self) -> Result<(), BootFault> {
        *self.0.lock().map_err(|_| fault("poisoned NVN sync"))? = Sync::Retired;
        Ok(())
    }
}

pub(super) fn sync_wait(
    call: &mut Call<'_>,
    issue: Option<Issue>,
    timeout: u64,
) -> Result<(), BootFault> {
    let Some(issue) = issue else {
        // No fence exists to wait for: FAILED, not TIMEOUT_EXPIRED.
        call.cpu.x[0] = 3;
        return Ok(());
    };
    match issue.receipt()? {
        Some(None) => call.cpu.x[0] = 0,
        Some(Some(receipt)) if receipt.completed().map_err(fault)? => call.cpu.x[0] = 0,
        _ if timeout == 0 => call.cpu.x[0] = 2,
        Some(Some(receipt)) => return defer_wait(call, receipt, timeout, true),
        None => {
            let started = Instant::now();
            let deadline = if timeout == u64::MAX {
                None
            } else {
                Some(
                    started
                        .checked_add(Duration::from_nanos(timeout))
                        .ok_or_else(|| fault("NVN sync timeout overflow"))?,
                )
            };
            call.defer_poll(
                move || {
                    let remaining = deadline.map_or(u64::MAX, |deadline| {
                        u64::try_from(
                            deadline
                                .saturating_duration_since(Instant::now())
                                .as_nanos(),
                        )
                        .unwrap_or(u64::MAX)
                    });
                    if let Some(receipt) = issue.receipt()? {
                        let ready = receipt.map_or(Ok(true), |receipt| {
                            receipt.wait_timeout(remaining).map_err(fault)
                        })?;
                        Ok(Some(Some(if ready { 1 } else { 2 })))
                    } else {
                        Ok((remaining == 0).then_some(Some(2)))
                    }
                },
                deadline,
                false,
            )?;
        }
    }
    Ok(())
}

pub(super) fn defer_wait(
    call: &mut Call<'_>,
    receipt: nvn::Submission,
    timeout: u64,
    returns_status: bool,
) -> Result<(), BootFault> {
    call.defer_host(move || {
        let _wait = platform::frame_trace::Span::begin(
            "nvn_cpu_gpu_wait",
            format_args!("batch={} timeout_ns={timeout}", receipt.value()),
        );
        let completed = receipt.wait_timeout(timeout).map_err(fault)?;
        if returns_status {
            Ok(Some(if completed { 1 } else { 2 }))
        } else if completed {
            Ok(None)
        } else {
            Err(fault("NVN queue finish did not complete"))
        }
    })
}
