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

const THREAD_PROGRAM_SETS: usize = 256;
const THREAD_PROGRAM_WAYS: usize = 4;
const THREAD_PROGRAM_LEN: usize = THREAD_PROGRAM_SETS * THREAD_PROGRAM_WAYS;

const THREAD_WINDOW_SETS: usize = 256;
const THREAD_WINDOW_WAYS: usize = 4;
const THREAD_WINDOW_LEN: usize = THREAD_WINDOW_SETS * THREAD_WINDOW_WAYS;

const THREAD_WORD_SETS: usize = 256;
const THREAD_WORD_WAYS: usize = 4;
const THREAD_WORD_LEN: usize = THREAD_WORD_SETS * THREAD_WORD_WAYS;

struct WindowSliceEntry {
    hash: u64,
    slice: Arc<[Window]>,
}

struct ThreadWindowSlices {
    entries: Vec<Option<WindowSliceEntry>>,
    empty: Option<Arc<[Window]>>,
}

impl ThreadWindowSlices {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
            empty: None,
        }
    }

    #[inline]
    fn ensure_init(&mut self) {
        if self.entries.is_empty() {
            self.entries.resize_with(THREAD_WINDOW_LEN, || None);
        }
    }

    #[inline]
    fn empty(&mut self) -> Arc<[Window]> {
        let _ = empty_windows;
        self.empty.get_or_insert_with(|| Arc::from([])).clone()
    }

    fn intern(
        &mut self,
        windows: &[Window],
        evicted: &mut Option<WindowSliceEntry>,
    ) -> Arc<[Window]> {
        if windows.is_empty() {
            return self.empty();
        }
        let hash = windows_hash(windows);
        let base = ((hash as usize) & (THREAD_WINDOW_SETS - 1)) * THREAD_WINDOW_WAYS;
        if !self.entries.is_empty() {
            for way in 0..THREAD_WINDOW_WAYS {
                let idx = base + way;
                if let Some(entry) = &self.entries[idx]
                    && entry.hash == hash
                    && entry.slice.as_ref() == windows
                {
                    let slice = entry.slice.clone();
                    if way != 0 {
                        self.entries.swap(base, idx);
                    }
                    return slice;
                }
            }
        }
        let slice: Arc<[Window]> = Arc::from(windows);
        self.ensure_init();
        *evicted = self.entries[base + THREAD_WINDOW_WAYS - 1].take();
        self.entries[base..base + THREAD_WINDOW_WAYS].rotate_right(1);
        self.entries[base] = Some(WindowSliceEntry {
            hash,
            slice: slice.clone(),
        });
        slice
    }
}

struct WordSliceEntry {
    hash: u64,
    slice: Arc<[Option<u32>]>,
}

struct ThreadWordSlices {
    entries: Vec<Option<WordSliceEntry>>,
    empty: Option<Arc<[Option<u32>]>>,
}

impl ThreadWordSlices {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
            empty: None,
        }
    }

    #[inline]
    fn ensure_init(&mut self) {
        if self.entries.is_empty() {
            self.entries.resize_with(THREAD_WORD_LEN, || None);
        }
    }

    #[inline]
    fn empty(&mut self) -> (Arc<[Option<u32>]>, u64) {
        (
            self.empty.get_or_insert_with(|| Arc::from([])).clone(),
            EMPTY_WORDS_HASH,
        )
    }

    fn intern(
        &mut self,
        words: &[Option<u32>],
        evicted: &mut Option<WordSliceEntry>,
    ) -> (Arc<[Option<u32>]>, u64) {
        if words.is_empty() {
            return self.empty();
        }
        let hash = words_hash(words);
        let base = ((hash as usize) & (THREAD_WORD_SETS - 1)) * THREAD_WORD_WAYS;
        if !self.entries.is_empty() {
            for way in 0..THREAD_WORD_WAYS {
                let idx = base + way;
                if let Some(entry) = &self.entries[idx]
                    && entry.hash == hash
                    && entry.slice.as_ref() == words
                {
                    let slice = entry.slice.clone();
                    if way != 0 {
                        self.entries.swap(base, idx);
                    }
                    return (slice, hash);
                }
            }
        }
        let slice: Arc<[Option<u32>]> = Arc::from(words);
        self.ensure_init();
        *evicted = self.entries[base + THREAD_WORD_WAYS - 1].take();
        self.entries[base..base + THREAD_WORD_WAYS].rotate_right(1);
        self.entries[base] = Some(WordSliceEntry {
            hash,
            slice: slice.clone(),
        });
        (slice, hash)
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

struct ThreadGeometry {
    programs: ThreadProgramInputs,
    windows: ThreadWindowSlices,
    words: ThreadWordSlices,
}

impl ThreadGeometry {
    const fn new() -> Self {
        Self {
            programs: ThreadProgramInputs::new(),
            windows: ThreadWindowSlices::new(),
            words: ThreadWordSlices::new(),
        }
    }
}

thread_local! {
    static THREAD_GEOMETRY: std::cell::RefCell<ThreadGeometry> =
        const { std::cell::RefCell::new(ThreadGeometry::new()) };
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

const EMPTY_WORDS_HASH: u64 = 0x9e37_79b9_7f4a_7c15;

#[inline]
pub(super) fn words_hash(words: &[Option<u32>]) -> u64 {
    if words.is_empty() {
        return EMPTY_WORDS_HASH;
    }
    let mut h = platform::fast_hash::FastHasher::default();
    h.write_usize(words.len());
    for word in words {
        let encoded = match word {
            Some(v) => (1u64 << 32) | u64::from(*v),
            None => 0,
        };
        h.write_u64(encoded);
    }
    h.finish()
}

#[inline]
fn program_set(program: &Arc<program::Program>) -> usize {
    let ptr = Arc::as_ptr(program) as usize;
    let h = (ptr as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    (((h ^ (h >> 32)) as usize) & (THREAD_PROGRAM_SETS - 1)) * THREAD_PROGRAM_WAYS
}

fn with_thread_inputs<R>(
    program: &Arc<program::Program>,
    f: impl FnOnce(
        &mut InputsState,
        &mut ThreadWindowSlices,
        &mut ThreadWordSlices,
        &mut Option<WindowSliceEntry>,
        &mut Option<WordSliceEntry>,
    ) -> R,
) -> R {
    let base = program_set(program);
    let target = Arc::as_ptr(program);
    let mut evicted_state = None;
    let mut evicted_window = None;
    let mut evicted_word = None;
    let out = THREAD_GEOMETRY.with(|cell| {
        let mut tl = cell.borrow_mut();
        let ThreadGeometry {
            programs,
            windows,
            words,
        } = &mut *tl;
        programs.ensure_init();
        let mut hit = None;
        for way in 0..THREAD_PROGRAM_WAYS {
            let idx = base + way;
            if let Some(entry) = &programs.entries[idx]
                && entry.program.as_ptr() == target
            {
                hit = Some(way);
                break;
            }
        }
        let slot = match hit {
            Some(0) => base,
            Some(way) => {
                programs.entries.swap(base, base + way);
                base
            }
            None => {
                // Prefer replacing an empty or dead slot before evicting LRU.
                let fresh = InputsState {
                    program: Arc::downgrade(program),
                    ..Default::default()
                };
                if let Some(dead) = (0..THREAD_PROGRAM_WAYS).find(|&way| {
                    programs.entries[base + way]
                        .as_ref()
                        .is_none_or(|e| e.program.strong_count() == 0)
                }) {
                    evicted_state = programs.entries[base + dead].replace(fresh);
                    if dead != 0 {
                        programs.entries.swap(base, base + dead);
                    }
                } else {
                    evicted_state = programs.entries[base + THREAD_PROGRAM_WAYS - 1].take();
                    programs.entries[base..base + THREAD_PROGRAM_WAYS].rotate_right(1);
                    programs.entries[base] = Some(fresh);
                }
                base
            }
        };
        f(
            programs.entries[slot].as_mut().unwrap(),
            windows,
            words,
            &mut evicted_window,
            &mut evicted_word,
        )
    });
    drop(evicted_state);
    drop(evicted_window);
    drop(evicted_word);
    out
}

pub(super) fn values_thread_local(
    source: &n::Source,
    program: &Arc<program::Program>,
    input: &dyn BindingRead,
    launch: Launch,
) -> Result<(Arc<Banks>, Arc<[Option<u32>]>, SparseWrites), BootFault> {
    with_thread_inputs(program, |state, _, words, _, evicted_word| {
        let (banks, words, _, sparse) =
            state.values_local(source, program, input, launch, words, evicted_word)?;
        Ok((banks, words, sparse))
    })
}

pub(super) fn capture_thread_local(
    source: &n::Source,
    program: &Arc<program::Program>,
    input: &dyn BindingRead,
    launch: Launch,
) -> Result<Capture, BootFault> {
    with_thread_inputs(
        program,
        |state, windows, words, evicted_window, evicted_word| {
            state.capture_local(
                source,
                program,
                input,
                launch,
                windows,
                words,
                evicted_window,
                evicted_word,
            )
        },
    )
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
    state: Option<Box<InputsState>>,
}

pub(super) struct Capture {
    pub banks: Arc<Banks>,
    pub words: Arc<[Option<u32>]>,
    pub words_hash: u64,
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
        word_cache: &mut ThreadWordSlices,
        evicted_word: &mut Option<WordSliceEntry>,
    ) -> Result<(Arc<Banks>, Arc<[Option<u32>]>, u64, SparseWrites), BootFault> {
        let (banks, changed, sparse) = self.captured.capture(&program.banks, input, launch)?;
        let (words, words_hash) = match &mut self.words {
            Some(previous)
                if program.same_handle_inputs(source, changed, previous, &banks, launch) =>
            {
                previous.launch = launch;
                if !Arc::ptr_eq(&previous.banks, &banks) {
                    previous.banks = banks.clone();
                }
                (previous.words.clone(), previous.words_hash)
            }
            slot => {
                let mut buf: smallvec::SmallVec<[Option<u32>; 16]> = smallvec::SmallVec::new();
                let uses_compute = program.handles_into(source, &banks, launch, &mut buf);
                if let Some(previous) = slot
                    && previous.words.as_ref() == buf.as_slice()
                {
                    previous.launch = launch;
                    previous.uses_compute = uses_compute;
                    if !Arc::ptr_eq(&previous.banks, &banks) {
                        previous.banks = banks.clone();
                    }
                    (previous.words.clone(), previous.words_hash)
                } else {
                    let (words, words_hash) = word_cache.intern(buf.as_slice(), evicted_word);
                    *slot = Some(program::SelectorWords {
                        banks: banks.clone(),
                        launch,
                        words: words.clone(),
                        words_hash,
                        uses_compute,
                    });
                    (words, words_hash)
                }
            }
        };
        Ok((banks, words, words_hash, sparse))
    }

    #[allow(clippy::too_many_arguments)]
    fn capture_local(
        &mut self,
        source: &n::Source,
        program: &Arc<program::Program>,
        input: &dyn BindingRead,
        launch: Launch,
        window_cache: &mut ThreadWindowSlices,
        word_cache: &mut ThreadWordSlices,
        evicted_window: &mut Option<WindowSliceEntry>,
        evicted_word: &mut Option<WordSliceEntry>,
    ) -> Result<Capture, BootFault> {
        let (banks, words, words_hash, sparse) =
            self.values_local(source, program, input, launch, word_cache, evicted_word)?;
        let mask = program.windows.owner_mask();
        let (windows, bound_loan) = if mask == 0 {
            let bound_loan = self.bounds.is_some();
            let windows = self
                .bounds
                .get_or_insert_with(|| window_cache.empty())
                .clone();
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
                    self.bounds = Some(window_cache.intern(windows.as_slice(), evicted_window));
                }
                if let Some(proof) = self.proof.as_mut() {
                    owners.retain_into(proof);
                } else {
                    self.proof = Some(owners.retain());
                }
            }
            (self.bounds.clone().unwrap(), bound_loan)
        };
        Ok(Capture {
            banks,
            words,
            words_hash,
            sparse,
            windows,
            bound_loan,
        })
    }
}

impl Inputs {
    #[inline]
    pub fn is_site_owned(&self) -> bool {
        self.state.is_some()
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
        if let Some(state) = self.state.as_mut()
            && state.program.as_ptr() == Arc::as_ptr(program)
        {
            let mut evicted_word = None;
            let result = THREAD_GEOMETRY.with(|cell| {
                let mut tl = cell.borrow_mut();
                let (banks, words, _, sparse) = state.values_local(
                    source,
                    program,
                    input,
                    launch,
                    &mut tl.words,
                    &mut evicted_word,
                )?;
                Ok((banks, words, sparse))
            });
            drop(evicted_word);
            return result;
        }
        values_thread_local(source, program, input, launch)
    }

    pub fn capture(
        &mut self,
        source: &n::Source,
        program: &Arc<program::Program>,
        input: &dyn BindingRead,
        launch: Launch,
    ) -> Result<Capture, BootFault> {
        if let Some(state) = self.state.as_mut()
            && state.program.as_ptr() == Arc::as_ptr(program)
        {
            let mut evicted_window = None;
            let mut evicted_word = None;
            let result = THREAD_GEOMETRY.with(|cell| {
                let mut tl = cell.borrow_mut();
                let ThreadGeometry { windows, words, .. } = &mut *tl;
                state.capture_local(
                    source,
                    program,
                    input,
                    launch,
                    windows,
                    words,
                    &mut evicted_window,
                    &mut evicted_word,
                )
            });
            drop(evicted_window);
            drop(evicted_word);
            return result;
        }
        let state = self.state.insert(Box::new(InputsState {
            program: Arc::downgrade(program),
            ..Default::default()
        }));
        let mut evicted_window = None;
        let mut evicted_word = None;
        let result = THREAD_GEOMETRY.with(|cell| {
            let mut tl = cell.borrow_mut();
            let ThreadGeometry { windows, words, .. } = &mut *tl;
            state.capture_local(
                source,
                program,
                input,
                launch,
                windows,
                words,
                &mut evicted_window,
                &mut evicted_word,
            )
        });
        drop(evicted_window);
        drop(evicted_word);
        result
    }
}
