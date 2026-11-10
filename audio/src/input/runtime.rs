use super::{Parameters, Result, ResultCode as Code, ring::Ring, state::State};
use memory::AddressSpace;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    permission: Arc<AtomicBool>,
    signal_state: Arc<dyn Fn() + Send + Sync>,
    signal_data: Arc<dyn Fn() + Send + Sync>,
}
/// The owner must join (drop) this worker before releasing either event.
pub struct Capture {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl Capture {
    pub fn new(
        memory: Arc<Mutex<AddressSpace>>,
        base: u64,
        bytes: u64,
        device: u32,
        permission: Arc<AtomicBool>,
        signal_state: Arc<dyn Fn() + Send + Sync>,
        signal_data: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self> {
        super::resolve(device)?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                ring: Ring::new(memory, base, bytes)?,
                device,
                stream: None,
                engaged: false,
                faulted: false,
                closing: false,
                gain: 0.0,
                rate: 0,
                threshold: None,
            }),
            wake: Condvar::new(),
            permission,
            signal_state,
            signal_data,
        });
        let worker = shared.clone();
        let thread = std::thread::Builder::new()
            .name("microphone".into())
            .spawn(move || run(worker))
            .map_err(|_| Code::FAILED)?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, State>> {
        self.shared.state.lock().map_err(|_| Code::FAILED)
    }
    fn permitted(&self) -> Result<()> {
        if self.shared.permission.load(Ordering::Acquire) {
            Ok(())
        } else {
            eprintln!("microphone: capture permission required; physical device remains closed");
            Err(Code::FAILED)
        }
    }
    pub fn open(&self, p: Parameters) -> Result<()> {
        self.permitted()?;
        self.lock()?.open(p)?;
        (self.shared.signal_state)();
        Ok(())
    }
    pub fn close(&self) -> Result<()> {
        self.lock()?.close();
        (self.shared.signal_state)();
        Ok(())
    }
    pub fn phase(&self) -> Result<u32> {
        Ok(self.lock()?.phase())
    }
    pub fn gain(&self) -> Result<f32> {
        Ok(self.lock()?.gain)
    }
    pub fn set_gain(&self, gain: f32, ramp: i64) -> Result<()> {
        let mut state = self.lock()?;
        if state.stream.is_none() {
            return Err(Code::FAILED);
        }
        if ramp != 0 {
            return Err(Code::UNSUPPORTED);
        }
        if !gain.is_finite() || !(0.0..=128.0).contains(&gain) {
            return Err(Code::BAD_ARGUMENT);
        }
        state.stream.as_mut().ok_or(Code::FAILED)?.gain(gain)?;
        state.gain = gain;
        Ok(())
    }
    pub fn engage(&self, start: bool, device: u32) -> Result<()> {
        if start {
            self.permitted()?;
        }
        let mut state = self.lock()?;
        if device != 0 && device != state.device {
            return Err(Code::BAD_ARGUMENT);
        }
        if state.phase() == 0 {
            return Err(Code::FAILED);
        }
        if let Err(error) = state.engage(start) {
            state.fault();
            (self.shared.signal_state)();
            return Err(error);
        }
        (self.shared.signal_state)();
        self.shared.wake.notify_all();
        Ok(())
    }
    pub fn data_event(&self, mode: u32, threshold: u32) -> Result<()> {
        let mut state = self.lock()?;
        if state.stream.is_none() || threshold >= state.ring.slots {
            return Err(Code::BAD_ARGUMENT);
        }
        if mode != 2 {
            return Err(Code::UNSUPPORTED);
        }
        state.threshold = Some(threshold);
        match state.pump() {
            Ok(true) => (self.shared.signal_data)(),
            Ok(false) => {}
            Err(error) => {
                state.fault();
                (self.shared.signal_state)();
                return Err(error);
            }
        }
        Ok(())
    }
    pub fn clear_data_event(&self) -> Result<()> {
        self.lock()?.threshold = None;
        Ok(())
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closing = true;
            self.shared.wake.notify_all();
        }
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
        self.shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .close();
        (self.shared.signal_state)();
    }
}
fn run(shared: Arc<Shared>) {
    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    while !state.closing {
        if state.stream.is_some() && !state.faulted {
            if !shared.permission.load(Ordering::Acquire) {
                state.fault();
                state.stream = None;
                eprintln!("microphone: capture permission revoked; device closed");
                (shared.signal_state)();
            } else {
                match state.pump() {
                    Ok(true) => (shared.signal_data)(),
                    Ok(false) => {}
                    Err(error) => {
                        state.fault();
                        eprintln!("microphone: capture fault {error:?}");
                        (shared.signal_state)();
                    }
                }
            }
        }
        state = shared
            .wake
            .wait_timeout(state, std::time::Duration::from_millis(5))
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
    drop(state);
    super::device::cleanup_thread();
}
