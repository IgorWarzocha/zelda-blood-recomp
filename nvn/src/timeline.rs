use crate::{Error, context::Context, fault::Snapshot};
use ash::vk;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

static NEXT_TRACE_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Timeline {
    pub ctx: Arc<Context>,
    pub semaphore: vk::Semaphore,
    pub trace_id: u64,
    lost: AtomicBool,
    observed: AtomicU64,
    submit_error: OnceLock<Error>,
}
impl Timeline {
    pub fn new(ctx: &Arc<Context>) -> Result<Arc<Self>, Error> {
        let mut kind =
            vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
        let semaphore = unsafe {
            ctx.vk.create_semaphore(
                &vk::SemaphoreCreateInfo::default().push_next(&mut kind),
                None,
            )
        }?;
        Ok(Arc::new(Self {
            ctx: ctx.clone(),
            semaphore,
            trace_id: if platform::frame_trace::configured() {
                NEXT_TRACE_ID.fetch_add(1, Ordering::Relaxed)
            } else {
                0
            },
            lost: AtomicBool::new(false),
            observed: AtomicU64::new(0),
            submit_error: OnceLock::new(),
        }))
    }
    pub(crate) fn record_submit_error(&self, error: Error) {
        if matches!(error, Error::Vulkan(vk::Result::ERROR_DEVICE_LOST)) {
            self.lost.store(true, Ordering::Release);
        }
        let _ = self.submit_error.set(error);
    }
    #[inline]
    pub(crate) fn check_submit_error(&self) -> Result<(), Error> {
        if let Some(error) = self.submit_error.get() {
            return Err(error.clone());
        }
        Ok(())
    }
    pub fn completed(&self) -> Result<u64, Error> {
        self.check_alive_fast()?;
        let completed = self.track(
            unsafe { self.ctx.vk.get_semaphore_counter_value(self.semaphore) }.map_err(Into::into),
        )?;
        if completed > self.observed.load(Ordering::Acquire) {
            self.check_alive_strict()?;
            Ok(self.remember(completed))
        } else {
            self.check_alive()?;
            Ok(completed)
        }
    }
    fn remember(&self, value: u64) -> u64 {
        let observed = self.observed.load(Ordering::Acquire);
        if observed < value {
            self.observed.fetch_max(value, Ordering::AcqRel).max(value)
        } else {
            observed
        }
    }
    fn known_complete(&self, value: u64) -> Result<bool, Error> {
        self.check_alive_fast()?;
        Ok(self.observed.load(Ordering::Acquire) >= value)
    }
    pub(crate) fn observed(&self) -> u64 {
        self.observed.load(Ordering::Acquire)
    }
    pub(crate) fn wait_value(&self, value: u64) -> Result<(), Error> {
        if self.known_complete(value)? {
            return Ok(());
        }
        let sem = [self.semaphore];
        let values = [value];
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&sem)
            .values(&values);
        match unsafe { self.ctx.vk.wait_semaphores(&info, u64::MAX) } {
            Ok(()) => {
                self.check_alive_strict()?;
                self.remember(value);
                Ok(())
            }
            Err(err) => self.track(Err(err.into())),
        }
    }
    #[inline]
    pub fn check_alive_fast(&self) -> Result<(), Error> {
        self.check_submit_error()?;
        self.ctx
            .renderer
            .check_fast()
            .map_err(|e| Error::Loader(format!("GameRenderer device fault: {e:?}")))?;
        if self.lost.load(Ordering::Acquire) {
            Err(vk::Result::ERROR_DEVICE_LOST.into())
        } else {
            Ok(())
        }
    }
    pub fn check_alive(&self) -> Result<(), Error> {
        self.check_submit_error()?;
        self.ctx
            .renderer
            .check()
            .map_err(|e| Error::Loader(format!("GameRenderer device fault: {e:?}")))?;
        if self.lost.load(Ordering::Acquire) {
            Err(vk::Result::ERROR_DEVICE_LOST.into())
        } else {
            Ok(())
        }
    }
    pub fn check_alive_strict(&self) -> Result<(), Error> {
        self.check_submit_error()?;
        self.ctx
            .renderer
            .check_strict()
            .map_err(|e| Error::Loader(format!("GameRenderer device fault: {e:?}")))?;
        if self.lost.load(Ordering::Acquire) {
            Err(vk::Result::ERROR_DEVICE_LOST.into())
        } else {
            Ok(())
        }
    }
    pub fn track<T>(&self, status: Result<T, Error>) -> Result<T, Error> {
        if matches!(&status, Err(Error::Vulkan(vk::Result::ERROR_DEVICE_LOST))) {
            self.lost.store(true, Ordering::Release);
        }
        status
    }
}
impl Drop for Timeline {
    fn drop(&mut self) {
        unsafe { self.ctx.vk.destroy_semaphore(self.semaphore, None) }
    }
}

/// Fault verdict slot for a submission. Either already resolved synchronously or
/// populated by `nvn-submit` strictly before `vkQueueSubmit2` signals `value`.
#[derive(Clone)]
pub(crate) enum VerdictSlot {
    Ready(Arc<Snapshot>),
    Deferred(Arc<OnceLock<Option<Arc<Snapshot>>>>),
}

impl VerdictSlot {
    #[inline]
    fn get(&self) -> Option<&Arc<Snapshot>> {
        match self {
            Self::Ready(snapshot) => Some(snapshot),
            Self::Deferred(cell) => cell.get().and_then(Option::as_ref),
        }
    }

    #[inline]
    fn is_verified_clean(&self) -> bool {
        match self {
            Self::Ready(snapshot) => snapshot.is_verified_clean(),
            Self::Deferred(cell) => match cell.get() {
                Some(Some(snapshot)) => snapshot.is_verified_clean(),
                Some(None) => true,
                None => false,
            },
        }
    }
}

/// Host observation points slot for a submission. Populated by `nvn-submit`
/// before `vkQueueSubmit2`; while still unset, observers safely fall back to
/// the whole-batch `Submission`.
#[derive(Clone)]
pub(crate) struct HostPointsSlot(
    pub(crate) Arc<OnceLock<Arc<[Arc<crate::host_observation::Point>]>>>,
);

impl HostPointsSlot {
    #[inline]
    pub(crate) fn as_slice(&self) -> Option<&[Arc<crate::host_observation::Point>]> {
        self.0.get().map(|points| &**points)
    }
}

/// A physical queue receipt. Waiting needs neither the SDK lock nor the submitting Device borrow.
#[derive(Clone)]
pub struct Submission {
    pub(crate) timeline: Arc<Timeline>,
    pub(crate) value: u64,
    // Monotonic NVN acceptance of the original queue call. Zero for untraced
    // submissions and derived wait receipts without their own queue call.
    pub(crate) trace_accepted_ns: u64,
    pub(crate) verdict: Option<VerdictSlot>,
    pub(crate) released_timestamps: Option<Arc<[u64]>>,
    pub(crate) host_points: Option<HostPointsSlot>,
    // Latest original event signal for each exact physical word. The
    // individual receipts have no nested event map or whole-tail ownership.
    pub(crate) event_points: Option<Arc<std::collections::BTreeMap<u64, Submission>>>,
}
impl Submission {
    pub fn value(&self) -> u64 {
        self.value
    }

    /// The original accepted event command's completion, not the batch tail.
    /// The alias owner still qualifies current bytes and backing incarnation.
    pub fn event_receipt(&self, address: u64) -> Option<&Self> {
        self.event_points.as_ref()?.get(&address)
    }

    /// Timeline values only order receipts from their original queue.
    pub fn same_timeline(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.timeline, &other.timeline)
    }

    /// Exact mapped report releases recorded in this physical batch. The
    /// alias owner must still establish current raw authority before use.
    pub fn released_timestamps(&self) -> impl Iterator<Item = std::ops::Range<u64>> + '_ {
        self.released_timestamps
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|&start| start..start + 16)
    }
    /// Lock-free check that this receipt was already observed complete with no fault or verdict.
    #[inline]
    pub fn is_known_complete(&self) -> bool {
        self.timeline.submit_error.get().is_none()
            && !self.timeline.lost.load(Ordering::Acquire)
            && !self.timeline.ctx.renderer.is_faulted()
            && self.timeline.observed.load(Ordering::Acquire) >= self.value
            && self.verdict.as_ref().is_none_or(|v| v.is_verified_clean())
    }

    pub fn completed(&self) -> Result<bool, Error> {
        self.timeline.check_submit_error()?;
        if self.timeline.observed.load(Ordering::Acquire) >= self.value
            && !self.timeline.lost.load(Ordering::Acquire)
            && !self.timeline.ctx.renderer.is_faulted()
        {
            self.verify_verdict()?;
            return Ok(true);
        }
        if !self.timeline.known_complete(self.value)? && self.timeline.completed()? < self.value {
            return Ok(false);
        }
        self.verify_verdict()?;
        Ok(true)
    }
    pub fn wait_timeout(&self, nanoseconds: u64) -> Result<bool, Error> {
        if !self.wait_physical(nanoseconds)? {
            return Ok(false);
        }
        self.verify_verdict()?;
        Ok(true)
    }
    #[inline]
    fn verify_verdict(&self) -> Result<(), Error> {
        if let Some(receipt) = self.verdict.as_ref().and_then(VerdictSlot::get) {
            self.timeline.track(receipt.verify())?;
        }
        Ok(())
    }
    pub(crate) fn wait_physical(&self, nanoseconds: u64) -> Result<bool, Error> {
        if self.timeline.known_complete(self.value)? {
            return Ok(true);
        }
        let sem = [self.timeline.semaphore];
        let values = [self.value];
        // When the caller asks for an infinite wait, poll in bounded slices so
        // an asynchronous nvn-submit failure can wake the waiter instead of
        // parking indefinitely on an unsignalled timeline value.
        if nanoseconds == u64::MAX {
            const SLICE_NS: u64 = 50_000_000;
            loop {
                self.timeline.check_alive_fast()?;
                let info = vk::SemaphoreWaitInfo::default()
                    .semaphores(&sem)
                    .values(&values);
                match unsafe { self.timeline.ctx.vk.wait_semaphores(&info, SLICE_NS) } {
                    Ok(()) => {
                        self.timeline.check_alive_strict()?;
                        self.timeline.remember(self.value);
                        return Ok(true);
                    }
                    Err(vk::Result::TIMEOUT) => continue,
                    Err(err) => return self.timeline.track(Err(err.into())),
                }
            }
        }
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&sem)
            .values(&values);
        match unsafe { self.timeline.ctx.vk.wait_semaphores(&info, nanoseconds) } {
            Ok(()) => {
                self.timeline.check_alive_strict()?;
                self.timeline.remember(self.value);
                Ok(true)
            }
            Err(vk::Result::TIMEOUT) => {
                self.timeline.check_submit_error()?;
                Ok(false)
            }
            Err(err) => self.timeline.track(Err(err.into())),
        }
    }
}
