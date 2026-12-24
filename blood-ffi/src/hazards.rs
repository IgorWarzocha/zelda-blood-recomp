//! Safe Rust wrapper around the flat, zero-alloc Blood `hazards` ledger.

use crate::{check_trap, ensure_thread};

const EMPTY_SLOT: u32 = u32::MAX;
const ERR_GROW_SLOTS: i64 = -1;
const ERR_GROW_BUFFERS: i64 = -2;
const ERR_GROW_SCOPES: i64 = -3;
const ERR_GROW_INTERVALS: i64 = -4;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Interval {
    pub lo: u64,
    pub hi: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SpanScope {
    pub buffer: u64,
    pub offset: u64,
    pub len: u64,
    pub stages: u64,
    pub access: u64,
    pub write: u8,
    pub _pad0: u8,
    pub _pad1: u16,
    pub _pad2: u32,
}

impl SpanScope {
    #[inline(always)]
    pub const fn new(buffer: u64, offset: u64, len: u64, stages: u64, access: u64, write: bool) -> Self {
        Self {
            buffer,
            offset,
            len,
            stages,
            access,
            write: if write { 1 } else { 0 },
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Barrier {
    pub buffer: u64,
    pub offset: u64,
    pub size: u64,
    pub src_stages: u64,
    pub src_access: u64,
    pub dst_stages: u64,
    pub dst_access: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct State {
    buffer_count: u32,
    scope_bump: u32,
    interval_bump: u32,
    mru_idx: u32,
    mru_handle: u64,
    has_writers: u8,
    _pad0: u8,
    _pad1: u16,
    _pad2: u32,
}

impl Default for State {
    fn default() -> Self {
        Self {
            buffer_count: 0,
            scope_bump: 0,
            interval_bump: 0,
            mru_idx: EMPTY_SLOT,
            mru_handle: 0,
            has_writers: 0,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BufferEntry {
    handle: u64,
    writers_base: u32,
    writers_len: u32,
    writers_cap: u32,
    readers_base: u32,
    readers_len: u32,
    readers_cap: u32,
    visible_base: u32,
    visible_len: u32,
    visible_cap: u32,
    last_r_stages: u32,
    last_r_access: u32,
    last_r_lo: u64,
    last_r_size: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ScopeRow {
    stages: u64,
    access: u64,
    iv_base: u32,
    iv_len: u32,
    iv_cap: u32,
    write: u8,
    _pad0: u8,
    _pad1: u16,
}

unsafe extern "C" {
    fn zb_hazards_reset(st: *mut State, slots_ptr: *mut u32, slots_len: usize);
    fn zb_hazards_rehash(
        st: *const State,
        slots_ptr: *mut u32,
        slots_len: usize,
        buffers_ptr: *const BufferEntry,
        buffers_len: usize,
    );
    fn zb_hazards_read_only_batch(
        st: *mut State,
        slots_ptr: *mut u32,
        slots_len: usize,
        buffers_ptr: *mut BufferEntry,
        buffers_len: usize,
        scopes_ptr: *mut ScopeRow,
        scopes_len: usize,
        intervals_ptr: *mut Interval,
        intervals_len: usize,
        spans_ptr: *const SpanScope,
        spans_len: usize,
        out_ptr: *mut Barrier,
        out_len: usize,
    ) -> i64;
    fn zb_hazards_access_batch(
        st: *mut State,
        slots_ptr: *mut u32,
        slots_len: usize,
        buffers_ptr: *mut BufferEntry,
        buffers_len: usize,
        scopes_ptr: *mut ScopeRow,
        scopes_len: usize,
        intervals_ptr: *mut Interval,
        intervals_len: usize,
        spans_ptr: *const SpanScope,
        spans_len: usize,
        out_ptr: *mut Barrier,
        out_len: usize,
    ) -> i64;
    fn zb_hazards_mark_transfer_visible(
        st: *mut State,
        buffers_ptr: *mut BufferEntry,
        buffers_len: usize,
        scopes_ptr: *mut ScopeRow,
        scopes_len: usize,
        intervals_ptr: *mut Interval,
        intervals_len: usize,
        dst_stages: u64,
    ) -> i64;
}

/// Persistent Blood-executed buffer hazard tracker backed by flat Rust `Vec`s.
pub struct Hazards {
    state: State,
    slots: Vec<u32>,
    buffers: Vec<BufferEntry>,
    scopes: Vec<ScopeRow>,
    intervals: Vec<Interval>,
    // Return slice of reusable `out_barriers` — never truncates.
    out_barriers: Vec<Barrier>,
}

// Compile-time layout guard matching generated `zelda_blood.h`.
const _: () = {
    assert!(std::mem::size_of::<State>() == 32);
    assert!(std::mem::align_of::<State>() == 8);
    assert!(std::mem::size_of::<BufferEntry>() == 72);
    assert!(std::mem::align_of::<BufferEntry>() == 8);
    assert!(std::mem::size_of::<ScopeRow>() == 32);
    assert!(std::mem::align_of::<ScopeRow>() == 8);
    assert!(std::mem::size_of::<Interval>() == 16);
    assert!(std::mem::align_of::<Interval>() == 8);
    assert!(std::mem::size_of::<SpanScope>() == 48);
    assert!(std::mem::align_of::<SpanScope>() == 8);
    assert!(std::mem::size_of::<Barrier>() == 56);
    assert!(std::mem::align_of::<Barrier>() == 8);
};

impl Default for Hazards {
    fn default() -> Self {
        Self::new()
    }
}

impl Hazards {
    pub fn new() -> Self {
        Self {
            state: State::default(),
            slots: vec![EMPTY_SLOT; 128],
            buffers: vec![BufferEntry::default(); 64],
            scopes: vec![ScopeRow::default(); 256],
            intervals: vec![Interval::default(); 1024],
            out_barriers: vec![Barrier::default(); 64],
        }
    }

    #[inline]
    pub fn reset(&mut self) {
        ensure_thread();
        // SAFETY: All slices are exclusively borrowed and non-overlapping.
        unsafe {
            zb_hazards_reset(&mut self.state, self.slots.as_mut_ptr(), self.slots.len());
        }
        check_trap("zb_hazards_reset");
    }

    #[cold]
    fn grow(&mut self, code: i64) {
        match code {
            ERR_GROW_SLOTS => {
                let new_cap = (self.slots.len() * 2).max(128);
                self.slots.resize(new_cap, EMPTY_SLOT);
                // SAFETY: Exclusive `slots` and immutable `buffers` are disjoint.
                unsafe {
                    zb_hazards_rehash(
                        &self.state,
                        self.slots.as_mut_ptr(),
                        self.slots.len(),
                        self.buffers.as_ptr(),
                        self.buffers.len(),
                    );
                }
                check_trap("zb_hazards_rehash");
            }
            ERR_GROW_BUFFERS => {
                let new_cap = (self.buffers.len() * 2).max(64);
                self.buffers.resize(new_cap, BufferEntry::default());
            }
            ERR_GROW_SCOPES => {
                let new_cap = (self.scopes.len() * 2).max(256);
                self.scopes.resize(new_cap, ScopeRow::default());
            }
            ERR_GROW_INTERVALS => {
                let new_cap = (self.intervals.len() * 2).max(1024);
                self.intervals.resize(new_cap, Interval::default());
            }
            _ => unreachable!("unexpected hazards growth code {code}"),
        }
    }

    /// Evaluates a batch of read-only spans and returns the exact slice of
    /// emitted barriers (never truncates).
    #[inline]
    pub fn read_only_batch(&mut self, spans: &[SpanScope]) -> &[Barrier] {
        if spans.is_empty() {
            return &[];
        }
        ensure_thread();
        self.ensure_headroom(spans.len());
        // SAFETY: Every slice passed to Blood is disjoint and validly initialized.
        let rc = unsafe {
            zb_hazards_read_only_batch(
                &mut self.state,
                self.slots.as_mut_ptr(),
                self.slots.len(),
                self.buffers.as_mut_ptr(),
                self.buffers.len(),
                self.scopes.as_mut_ptr(),
                self.scopes.len(),
                self.intervals.as_mut_ptr(),
                self.intervals.len(),
                spans.as_ptr(),
                spans.len(),
                self.out_barriers.as_mut_ptr(),
                self.out_barriers.len(),
            )
        };
        crate::debug_check_trap("zb_hazards_read_only_batch");
        assert!(
            rc >= 0 && (rc as usize) <= self.out_barriers.len(),
            "zb_hazards_read_only_batch unexpected result {rc} (out_cap={})",
            self.out_barriers.len()
        );
        &self.out_barriers[..rc as usize]
    }

    /// Evaluates a batch of read/write spans and returns the exact slice of
    /// emitted barriers (never truncates).
    #[inline]
    pub fn access_batch(&mut self, spans: &[SpanScope]) -> &[Barrier] {
        if spans.is_empty() {
            return &[];
        }
        ensure_thread();
        self.ensure_headroom(spans.len());
        // SAFETY: Every slice passed to Blood is disjoint and validly initialized.
        let rc = unsafe {
            zb_hazards_access_batch(
                &mut self.state,
                self.slots.as_mut_ptr(),
                self.slots.len(),
                self.buffers.as_mut_ptr(),
                self.buffers.len(),
                self.scopes.as_mut_ptr(),
                self.scopes.len(),
                self.intervals.as_mut_ptr(),
                self.intervals.len(),
                spans.as_ptr(),
                spans.len(),
                self.out_barriers.as_mut_ptr(),
                self.out_barriers.len(),
            )
        };
        crate::debug_check_trap("zb_hazards_access_batch");
        assert!(
            rc >= 0 && (rc as usize) <= self.out_barriers.len(),
            "zb_hazards_access_batch unexpected result {rc} (out_cap={})",
            self.out_barriers.len()
        );
        &self.out_barriers[..rc as usize]
    }

    #[inline]
    pub fn mark_transfer_writes_visible(&mut self, dst_stages: u64) {
        if self.state.has_writers == 0 {
            return;
        }
        ensure_thread();
        self.ensure_headroom(self.state.buffer_count as usize);
        loop {
            // SAFETY: Every slice passed to Blood is disjoint and validly initialized.
            let rc = unsafe {
                zb_hazards_mark_transfer_visible(
                    &mut self.state,
                    self.buffers.as_mut_ptr(),
                    self.buffers.len(),
                    self.scopes.as_mut_ptr(),
                    self.scopes.len(),
                    self.intervals.as_mut_ptr(),
                    self.intervals.len(),
                    dst_stages,
                )
            };
            check_trap("zb_hazards_mark_transfer_visible");
            if rc >= 0 {
                return;
            }
            self.grow(rc);
        }
    }

    #[inline]
    fn ensure_headroom(&mut self, span_count: usize) {
        let count = self.state.buffer_count as usize;
        while (count + span_count + 1) * 3 > self.slots.len() * 2 {
            self.grow(ERR_GROW_SLOTS);
        }
        while count + span_count > self.buffers.len() {
            self.grow(ERR_GROW_BUFFERS);
        }
        let scope_bump = self.state.scope_bump as usize;
        let need_scopes = scope_bump.max(16) + span_count * 16;
        while self.scopes.len() - scope_bump < need_scopes {
            self.grow(ERR_GROW_SCOPES);
        }
        let iv_bump = self.state.interval_bump as usize;
        let need_ivs = iv_bump.max(64) + span_count * 32;
        while self.intervals.len() - iv_bump < need_ivs {
            self.grow(ERR_GROW_INTERVALS);
        }
        let need_out = iv_bump + span_count * 4 + 32;
        if self.out_barriers.len() < need_out {
            self.out_barriers.resize(need_out, Barrier::default());
        }
    }
}
