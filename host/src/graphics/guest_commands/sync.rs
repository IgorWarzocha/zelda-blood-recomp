//! A logical fence is published at acceptance, then binds one native
//! `Submission` receipt when the open `DirectRecorder` batch flushes.
use super::{BootFault, Call, fault};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Default)]
enum Value {
    #[default]
    Unfenced,
    Fenced(Issue),
    Retired,
}

#[derive(Default)]
struct Sync {
    next: u64,
    published: u64,
    value: Value,
}

impl Sync {
    fn fence_live(&self) -> Result<(), BootFault> {
        if matches!(self.value, Value::Retired) {
            return Err(fault("NVN command fences a finalized sync"));
        }
        Ok(())
    }

    fn reserve(&mut self) -> Result<u64, BootFault> {
        self.fence_live()?;
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| fault("NVN sync order exhausted"))?;
        Ok(self.next)
    }

    fn publish(&mut self, order: u64, issue: Issue) -> Result<(), BootFault> {
        self.fence_live()?;
        if order > self.published {
            self.published = order;
            self.value = Value::Fenced(issue);
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
pub(in crate::graphics::guest_commands) struct SyncPoint(Arc<Mutex<Sync>>);

impl SyncPoint {
    pub fn issue(&self) -> Result<Option<Issue>, BootFault> {
        match &self.0.lock().map_err(|_| fault("poisoned NVN sync"))?.value {
            Value::Unfenced => Ok(None),
            Value::Fenced(issue) => Ok(Some(issue.clone())),
            Value::Retired => Err(fault("NVN command refers to a finalized sync")),
        }
    }

    pub fn fence(&self, issue: Issue) -> Result<(), BootFault> {
        let mut sync = self.0.lock().map_err(|_| fault("poisoned NVN sync"))?;
        let order = sync.reserve()?;
        sync.publish(order, issue)
    }

    pub fn retire(&self) -> Result<(), BootFault> {
        self.0.lock().map_err(|_| fault("poisoned NVN sync"))?.value = Value::Retired;
        Ok(())
    }
}

#[derive(Clone)]
pub(in crate::graphics) struct Issue(Arc<Mutex<Option<Option<nvn::Submission>>>>, u64);

impl Issue {
    pub fn pending() -> Self {
        Self(
            Arc::new(Mutex::new(None)),
            platform::frame_trace::queue_id(),
        )
    }

    pub(super) fn trace_id(&self) -> u64 {
        self.1
    }

    pub(super) fn trace_sync(&self, edge: &str, sync: u64, lr: u64) {
        if platform::frame_trace::queue_detail() {
            platform::frame_trace::event(
                "nvn_sync",
                format_args!("edge={edge} sync={sync} issue={} lr={lr:#x}", self.1),
            );
        }
    }

    fn trace_receipt(id: u64, receipt: Option<&nvn::Submission>) {
        if id != 0 {
            platform::frame_trace::event(
                "nvn_receipt",
                format_args!("issue={id} batch={}", receipt.map_or(0, |r| r.value())),
            );
        }
    }

    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn issued(receipt: Option<nvn::Submission>) -> Self {
        let id = platform::frame_trace::queue_id();
        Self::trace_receipt(id, receipt.as_ref());
        Self(Arc::new(Mutex::new(Some(receipt))), id)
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
        Self::trace_receipt(self.1, receipt.as_ref());
        *issue = Some(receipt);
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
                    && !wait_receipt(&receipt, u64::MAX)?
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
                        let ready = receipt
                            .map_or(Ok(true), |receipt| wait_receipt(&receipt, remaining))?;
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

fn wait_receipt(receipt: &nvn::Submission, timeout: u64) -> Result<bool, BootFault> {
    let _wait = platform::frame_trace::Span::begin(
        "nvn_cpu_gpu_wait",
        format_args!("batch={} timeout_ns={timeout}", receipt.value()),
    );
    receipt.wait_timeout(timeout).map_err(fault)
}

pub(super) fn defer_wait(
    call: &mut Call<'_>,
    receipt: nvn::Submission,
    timeout: u64,
    returns_status: bool,
) -> Result<(), BootFault> {
    call.defer_host(move || {
        let completed = wait_receipt(&receipt, timeout)?;
        if returns_status {
            Ok(Some(if completed { 1 } else { 2 }))
        } else if completed {
            Ok(None)
        } else {
            Err(fault("NVN queue finish did not complete"))
        }
    })
}
