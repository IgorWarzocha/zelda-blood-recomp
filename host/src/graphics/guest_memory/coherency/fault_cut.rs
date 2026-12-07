//! An original native fault waiting for a queue pump can take that pump's
//! accepted release before the SDK owner becomes available.
use super::*;
use std::sync::{
    Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Default)]
pub(super) struct FaultCuts(Arc<Slot>);

#[derive(Default)]
struct Slot {
    waiting: AtomicBool,
    state: Mutex<Window>,
    changed: Condvar,
}

#[derive(Default)]
struct Window {
    pumping: bool,
    request: Request,
}

#[derive(Default)]
enum Request {
    #[default]
    Idle,
    Waiting(memory::CpuGuardFault),
    Ready(Result<FaultCutLoan, BootFault>),
    Closed,
}

pub(in crate::graphics) struct FaultCutWindow(Arc<Slot>);

pub(in crate::graphics) enum FaultCutLoan {
    Page(NativeRawPage),
    Range(PagePublication, u64),
}

impl Resources {
    pub(in crate::graphics) fn native_fault_cut_window(&self) -> FaultCutWindow {
        let cuts = &self.coherence.fault_cuts;
        cuts.0.lock().pumping = true;
        FaultCutWindow(cuts.0.clone())
    }

    pub(super) fn publish_fault_cut(&self, device: &nvn::Device, batch: u64) {
        let slot = &self.coherence.fault_cuts.0;
        if !slot.waiting.load(Ordering::Acquire) {
            return;
        }
        let fault = match &slot.lock().request {
            Request::Waiting(fault) => *fault,
            _ => return,
        };
        // Under the same queue owner that committed the cut. The waiter can
        // only leave on delivery or window close, not while we qualify it.
        let loan = if fault.max_bytes == PAGE_SIZE {
            self.lend_native_fault_cut(device, batch, fault)
                .map(|loan| loan.map(FaultCutLoan::Page))
        } else {
            self.lend_wide_fault_cut(device, batch, fault)
                .map(|loan| loan.map(|(work, bytes)| FaultCutLoan::Range(work, bytes)))
        };
        let result = match loan {
            Ok(None) => return,
            Ok(Some(raw)) => Ok(raw),
            Err(error) => Err(error),
        };
        slot.waiting.store(false, Ordering::Release);
        slot.lock().request = Request::Ready(result);
        slot.changed.notify_one();
    }
}

impl FaultCuts {
    pub(super) fn eligible(fault: memory::CpuGuardFault) -> bool {
        (!fault.write && fault.max_bytes == PAGE_SIZE) || fault.max_bytes > PAGE_SIZE
    }

    pub(super) fn wait(
        &self,
        fault: memory::CpuGuardFault,
    ) -> Result<Option<FaultCutLoan>, BootFault> {
        let mut window = self.0.lock();
        if !window.pumping {
            return Ok(None);
        }
        // Only the existing single-credit admission worker can park a head.
        assert!(
            matches!(window.request, Request::Idle),
            "native fault admission credit reused"
        );
        window.request = Request::Waiting(fault);
        self.0.waiting.store(true, Ordering::Release);
        let mut window = self
            .0
            .changed
            .wait_while(window, |window| {
                matches!(window.request, Request::Waiting(_))
            })
            .expect("native fault cut slot poisoned");
        self.0.waiting.store(false, Ordering::Release);
        match std::mem::take(&mut window.request) {
            Request::Ready(result) => result.map(Some),
            Request::Closed => Ok(None),
            _ => unreachable!("native fault woke without admission or window close"),
        }
    }
}

impl Slot {
    fn lock(&self) -> std::sync::MutexGuard<'_, Window> {
        self.state.lock().expect("native fault cut slot poisoned")
    }
}

impl Drop for FaultCutWindow {
    fn drop(&mut self) {
        let mut window = self.0.lock();
        window.pumping = false;
        if matches!(window.request, Request::Waiting(_)) {
            self.0.waiting.store(false, Ordering::Release);
            window.request = Request::Closed;
            self.0.changed.notify_one();
        }
    }
}
