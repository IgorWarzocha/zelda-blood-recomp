//! Reuse captured constant banks, selector words, and declared buffer owners.
use super::*;
use crate::graphics::guest_shaders::{
    banks::{
        BufferOwners, BufferProof,
        program::{CapturedBanks, SparseWrites},
    },
    roots::{WindowBuf, empty_windows},
};
use std::hash::Hasher;

const THREAD_PROGRAM_SETS: usize = 64;
const THREAD_PROGRAM_WAYS: usize = 2;
const THREAD_PROGRAM_LEN: usize = THREAD_PROGRAM_SETS * THREAD_PROGRAM_WAYS;

const THREAD_WINDOW_SETS: usize = 64;
const THREAD_WINDOW_WAYS: usize = 2;
const THREAD_WINDOW_LEN: usize = THREAD_WINDOW_SETS * THREAD_WINDOW_WAYS;

struct WindowSliceEntry {
    hash: u64,
    slice: Arc<[Window]>,
}

struct ThreadWindowSlices {
    entries: Vec<Option<WindowSliceEntry>>,
}

impl ThreadWindowSlices {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    #[inline]
    fn ensure_init(&mut self) {
        if self.entries.is_empty() {
            self.entries.resize_with(THREAD_WINDOW_LEN, || None);
        }
    }
}

struct ThreadProgramInputs {
    entries: Vec<Option<InputsState>>,
}

impl ThreadProgramInputs {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    #[inline]
    fn ensure_init(&mut self) {
        if self.entries.is_empty() {
            self.entries.resize_with(THREAD_PROGRAM_LEN, || None);
        }
    }
}

thread_local! {
    static THREAD_EMPTY_WINDOWS: Arc<[Window]> = {
        let _ = empty_windows;
        Arc::from([])
    };
    static THREAD_WINDOW_SLICES: std::cell::RefCell<ThreadWindowSlices> =
        const { std::cell::RefCell::new(ThreadWindowSlices::new()) };
    static THREAD_PROGRAM_INPUTS: std::cell::RefCell<ThreadProgramInputs> =
        const { std::cell::RefCell::new(ThreadProgramInputs::new()) };
}

#[inline]
fn thread_empty_windows() -> Arc<[Window]> {
    THREAD_EMPTY_WINDOWS.with(Arc::clone)
}

#[inline]
fn windows_hash(windows: &[Window]) -> u64 {
    let mut h = platform::fast_hash::FastHasher::default();
    h.write_usize(windows.len());
    for w in windows {
        h.write_u64(w.range.address);
        h.write_u64(w.range.size);
        h.write_u64((u64::from(w.access) << 8) | u64::from(w.ssbo_slot));
    }
    h.finish()
}

fn intern_windows(windows: &[Window]) -> Arc<[Window]> {
    if windows.is_empty() {
        return thread_empty_windows();
    }
    let hash = windows_hash(windows);
    let base = ((hash as usize) & (THREAD_WINDOW_SETS - 1)) * THREAD_WINDOW_WAYS;
    let hit = THREAD_WINDOW_SLICES.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.entries.is_empty() {
            return None;
        }
        for way in 0..THREAD_WINDOW_WAYS {
            let idx = base + way;
            if let Some(entry) = &cache.entries[idx]
                && entry.hash == hash
                && entry.slice.as_ref() == windows
            {
                let slice = entry.slice.clone();
                if way != 0 {
                    cache.entries.swap(base, idx);
                }
                return Some(slice);
            }
        }
        None
    });
    if let Some(slice) = hit {
        return slice;
    }
    let slice: Arc<[Window]> = Arc::from(windows);
    let evicted = THREAD_WINDOW_SLICES.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.ensure_init();
        let old = cache.entries[base].replace(WindowSliceEntry {
            hash,
            slice: slice.clone(),
        });
        std::mem::replace(&mut cache.entries[base + 1], old)
    });
    drop(evicted);
    slice
}

#[inline]
fn program_set(program: &Arc<program::Program>) -> usize {
    let ptr = Arc::as_ptr(program) as usize;
    let h = (ptr as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    (((h ^ (h >> 32)) as usize) & (THREAD_PROGRAM_SETS - 1)) * THREAD_PROGRAM_WAYS
}

fn with_thread_inputs<R>(
    program: &Arc<program::Program>,
    f: impl FnOnce(&mut InputsState) -> R,
) -> R {
    let base = program_set(program);
    let target = Arc::as_ptr(program);
    let mut evicted = None;
    let out = THREAD_PROGRAM_INPUTS.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.ensure_init();
        let mut hit = None;
        for way in 0..THREAD_PROGRAM_WAYS {
            let idx = base + way;
            if let Some(entry) = &cache.entries[idx]
                && entry.program.as_ptr() == target
            {
                hit = Some(way);
                break;
            }
        }
        let slot = match hit {
            Some(0) => base,
            Some(way) => {
                cache.entries.swap(base, base + way);
                base
            }
            None => {
                // Prefer replacing an empty or dead slot before evicting LRU.
                let fresh = InputsState {
                    program: Arc::downgrade(program),
                    ..Default::default()
                };
                if cache.entries[base]
                    .as_ref()
                    .is_none_or(|e| e.program.strong_count() == 0)
                {
                    evicted = cache.entries[base].replace(fresh);
                } else {
                    let prev_mru = cache.entries[base].replace(fresh);
                    evicted = std::mem::replace(&mut cache.entries[base + 1], prev_mru);
                }
                base
            }
        };
        f(cache.entries[slot].as_mut().unwrap())
    });
    drop(evicted);
    out
}

#[derive(Default)]
struct InputsState {
    program: Weak<program::Program>,
    proof: Option<BufferProof>,
    bounds: Option<Arc<[Window]>>,
    captured: CapturedBanks,
    words: Option<program::SelectorWords>,
}

#[derive(Default)]
pub(super) struct Inputs {
    state: InputsState,
    seen: bool,
}

pub(super) struct Capture {
    pub banks: Arc<Banks>,
    pub words: Arc<[Option<u32>]>,
    pub sparse: SparseWrites,
    pub windows: Arc<[Window]>,
    pub bound_loan: bool,
}

impl InputsState {
    fn values_local(
        &mut self,
        source: &n::Source,
        program: &Arc<program::Program>,
        input: &dyn BindingRead,
        launch: Launch,
    ) -> Result<(Arc<Banks>, Arc<[Option<u32>]>, SparseWrites), BootFault> {
        let (banks, changed, sparse) = self.captured.capture(&program.banks, input, launch)?;
        let words = match &mut self.words {
            Some(previous)
                if program.same_handle_inputs(source, changed, previous, &banks, launch) =>
            {
                previous.launch = launch;
                if !Arc::ptr_eq(&previous.banks, &banks) {
                    previous.banks = banks.clone();
                }
                previous.words.clone()
            }
            _ => {
                let selected = program.handles(source, banks.clone(), launch);
                let words = selected.words.clone();
                self.words = Some(selected);
                words
            }
        };
        Ok((banks, words, sparse))
    }

    fn capture_local(
        &mut self,
        source: &n::Source,
        program: &Arc<program::Program>,
        input: &dyn BindingRead,
        launch: Launch,
    ) -> Result<Capture, BootFault> {
        let (banks, words, sparse) = self.values_local(source, program, input, launch)?;
        let mask = program.windows.owner_mask();
        let (windows, bound_loan) = if mask == 0 {
            let bound_loan = self.bounds.is_some();
            let windows = self.bounds.get_or_insert_with(thread_empty_windows).clone();
            (windows, bound_loan)
        } else {
            let owners = BufferOwners::new(input, mask);
            let bound_loan = self
                .proof
                .as_ref()
                .is_some_and(|proof| owners.matches(proof));
            if !bound_loan {
                let mut windows = WindowBuf::new();
                program.windows.capture_windows(&owners, &mut windows);
                if !self
                    .bounds
                    .as_deref()
                    .is_some_and(|prior| prior == windows.as_slice())
                {
                    self.bounds = Some(intern_windows(windows.as_slice()));
                }
                self.proof = Some(owners.retain());
            }
            (self.bounds.clone().unwrap(), bound_loan)
        };
        Ok(Capture {
            banks,
            words,
            sparse,
            windows,
            bound_loan,
        })
    }
}

impl Inputs {
    #[inline]
    pub fn is_site_owned(&self) -> bool {
        !self.state.program.as_ptr().is_null()
    }

    pub fn values(
        &mut self,
        source: &n::Source,
        program: &Arc<program::Program>,
        input: &dyn BindingRead,
        launch: Launch,
        origin: &'static str,
    ) -> Result<(Arc<Banks>, Arc<[Option<u32>]>, SparseWrites), BootFault> {
        let _ = origin;
        if self.state.program.as_ptr() == Arc::as_ptr(program) {
            return self.state.values_local(source, program, input, launch);
        }
        with_thread_inputs(program, |state| {
            state.values_local(source, program, input, launch)
        })
    }

    pub fn capture(
        &mut self,
        source: &n::Source,
        program: &Arc<program::Program>,
        input: &dyn BindingRead,
        launch: Launch,
    ) -> Result<Capture, BootFault> {
        if self.state.program.as_ptr() == Arc::as_ptr(program) {
            return self.state.capture_local(source, program, input, launch);
        }
        if !self.seen {
            // Cold/ephemeral stage sites reuse the worker thread's warm
            // per-program proofs across consecutive draws in the same chunk.
            self.seen = true;
            return with_thread_inputs(program, |state| {
                state.capture_local(source, program, input, launch)
            });
        }
        self.state = InputsState {
            program: Arc::downgrade(program),
            ..Default::default()
        };
        self.state.capture_local(source, program, input, launch)
    }
}
