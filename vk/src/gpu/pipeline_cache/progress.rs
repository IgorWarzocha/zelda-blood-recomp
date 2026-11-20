//! Observe actual native creation calls independently of the driver-cache lock.
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Default)]
pub(super) struct Progress(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    next: u64,
    calls: BTreeMap<u64, Active>,
}
struct Active {
    kind: &'static str,
    count: usize,
    thread: String,
    started: Instant,
}
pub(super) struct Call {
    progress: Progress,
    id: u64,
}
impl Progress {
    pub(super) fn begin(&self, kind: &'static str, count: usize) -> Call {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.next += 1;
        let id = state.next;
        state.calls.insert(
            id,
            Active {
                kind,
                count,
                thread: std::thread::current().name().unwrap_or("unnamed").into(),
                started: Instant::now(),
            },
        );
        Call {
            progress: self.clone(),
            id,
        }
    }
    pub(super) fn report(&self) {
        let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for (&id, call) in &state.calls {
            if call.started.elapsed() >= Duration::from_secs(2) {
                eprintln!(
                    "vk.native_compile active id={id} kind={} pipelines={} thread={} elapsed_ms={}; native creation call has not returned, not GPU completion or a presented frame",
                    call.kind,
                    call.count,
                    call.thread,
                    call.started.elapsed().as_millis()
                );
            }
        }
    }
}
impl Call {
    pub(super) fn finish(mut self, success: bool) {
        self.remove(Some(success), false);
        self.id = 0;
    }
    pub(super) fn cache_probe_miss(mut self) {
        self.remove(Some(false), true);
        self.id = 0;
    }
    fn remove(&self, success: Option<bool>, cache_miss: bool) {
        let call = self
            .progress
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .calls
            .remove(&self.id);
        if let Some(call) = call {
            if call.started.elapsed() >= Duration::from_secs(1)
                || !cache_miss && success != Some(true)
            {
                eprintln!(
                    "vk.native_compile returned id={} kind={} pipelines={} thread={} elapsed_ms={} success={success:?} cache_miss={cache_miss}; native object creation only, not execution or presentation",
                    self.id,
                    call.kind,
                    call.count,
                    call.thread,
                    call.started.elapsed().as_millis()
                );
            }
        }
    }
}
impl Drop for Call {
    fn drop(&mut self) {
        if self.id != 0 {
            self.remove(None, false);
        }
    }
}
