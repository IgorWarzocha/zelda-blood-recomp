//! An original native read waiting for a queue pump can take a release from
//! that pump before the SDK owner becomes available.
use super::*;
use std::sync::{Condvar, LazyLock, Mutex};

static ENABLED: LazyLock<bool> = LazyLock::new(|| {
    std::env::var_os("ZELDA_NVN_FAULT_CUT_RELEASE").as_deref() == Some("1".as_ref())
});

#[derive(Clone, Default)]
pub(super) struct FaultCuts(Arc<Slot>);

#[derive(Default)]
struct Slot {
    state: Mutex<Window>,
    changed: Condvar,
}

#[derive(Default)]
struct Window {
    pumping: bool,
    request: Option<Request>,
}

struct Request {
    fault: memory::CpuGuardFault,
    closed: bool,
    ready: Option<Result<NativeRawPage, BootFault>>,
}

pub(in crate::graphics) struct FaultCutWindow(Arc<Slot>);

impl Resources {
    pub(in crate::graphics) fn native_fault_cut_window(&self) -> Option<FaultCutWindow> {
        if !*ENABLED {
            return None;
        }
        let cuts = &self.coherence.fault_cuts;
        cuts.state().pumping = true;
        Some(FaultCutWindow(cuts.0.clone()))
    }

    pub(super) fn publish_fault_cut(&self, device: &nvn::Device, batch: u64) {
        if !*ENABLED {
            return;
        }
        let cuts = &self.coherence.fault_cuts;
        let Some(fault) = cuts
            .state()
            .request
            .as_ref()
            .filter(|r| !r.closed && r.ready.is_none())
            .map(|r| r.fault)
        else {
            return;
        };
        // Under the same queue owner that committed the cut. The waiter can
        // only leave on delivery or window close, not while we qualify it.
        let result = match self.lend_native_fault_cut(device, batch, fault) {
            Ok(None) => return,
            Ok(Some(raw)) => Ok(raw),
            Err(error) => Err(error),
        };
        cuts.state().request.as_mut().unwrap().ready = Some(result);
        cuts.0.changed.notify_one();
    }
}

impl FaultCuts {
    pub(super) fn eligible(fault: memory::CpuGuardFault) -> bool {
        !fault.write && fault.max_bytes == PAGE_SIZE && *ENABLED
    }

    fn state(&self) -> std::sync::MutexGuard<'_, Window> {
        self.0.lock()
    }

    pub(super) fn wait(
        &self,
        fault: memory::CpuGuardFault,
    ) -> Result<Option<NativeRawPage>, BootFault> {
        let mut window = self.state();
        if !window.pumping {
            return Ok(None);
        }
        // Only the existing single-credit admission worker can park a head.
        assert!(
            window.request.is_none(),
            "native fault admission credit reused"
        );
        window.request = Some(Request {
            fault,
            closed: false,
            ready: None,
        });
        let mut window = self
            .0
            .changed
            .wait_while(window, |window| {
                let request = window.request.as_ref().unwrap();
                !request.closed && request.ready.is_none()
            })
            .expect("native fault cut slot poisoned");
        window.request.take().unwrap().ready.transpose()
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
        if let Some(request) = &mut window.request {
            request.closed = true;
            self.0.changed.notify_one();
        }
    }
}
