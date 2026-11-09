//! Window-thread identity, the job queue, and the video-ready gate.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread::ThreadId;

use crate::wake;

static WINDOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn store_window(ptr: usize) {
    WINDOW.store(ptr, std::sync::atomic::Ordering::Release);
}

pub fn window_ptr() -> usize {
    WINDOW.load(std::sync::atomic::Ordering::Acquire)
}

pub fn set_thread(id: ThreadId) {
    *thread().lock().unwrap_or_else(|err| err.into_inner()) = Some(id);
}

pub fn on_window_thread() -> bool {
    thread()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .as_ref()
        == Some(&std::thread::current().id())
}

pub fn thread_running() -> bool {
    thread()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .is_some()
}

pub fn wait_video() {
    let gate = gate();
    let mut ready = gate.ready.lock().unwrap_or_else(|err| err.into_inner());
    while !*ready {
        ready = gate.var.wait(ready).unwrap_or_else(|err| err.into_inner());
    }
}

pub fn mark_video() {
    let gate = gate();
    *gate.ready.lock().unwrap_or_else(|err| err.into_inner()) = true;
    gate.var.notify_all();
}

pub fn submit(job: Box<dyn FnOnce() + Send>) {
    jobs()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push_back(job);
    wake::poke();
}

pub fn drain() {
    loop {
        let next = jobs()
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .pop_front();
        let Some(job) = next else { break };
        job();
    }
}

pub fn call<T: Send + 'static>(fallback: T, job: impl FnOnce() -> T + Send + 'static) -> T {
    if on_window_thread() {
        return job();
    }
    if !thread_running() {
        return fallback;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    submit(Box::new(move || {
        let _ = tx.send(job());
    }));
    rx.recv().unwrap_or(fallback)
}

fn thread() -> &'static Mutex<Option<ThreadId>> {
    static THREAD: OnceLock<Mutex<Option<ThreadId>>> = OnceLock::new();
    THREAD.get_or_init(|| Mutex::new(None))
}

fn jobs() -> &'static Mutex<VecDeque<Box<dyn FnOnce() + Send>>> {
    static JOBS: OnceLock<Mutex<VecDeque<Box<dyn FnOnce() + Send>>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(VecDeque::new()))
}

struct Gate {
    ready: Mutex<bool>,
    var: Condvar,
}

fn gate() -> &'static Gate {
    static GATE: OnceLock<Gate> = OnceLock::new();
    GATE.get_or_init(|| Gate {
        ready: Mutex::new(false),
        var: Condvar::new(),
    })
}
