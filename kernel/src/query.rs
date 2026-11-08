//! `svc.c` adjustments around the main thread stack.
//!
//! `MapMemory` into that stack is rejected here. `QueryMemory` is routed to the
//! memory owner; [`clip_main_stack`] is the adjustment `svc.c` applies to its answer.

use crate::thread::GuestSpan;

pub const STATE_FREE: u32 = 0;
pub const STATE_STACK: u32 = 0xB;
pub const PERM_READ_WRITE: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryView {
    pub base: u64,
    pub size: u64,
    pub state: u32,
    pub perm: u32,
}

pub fn overlaps_main_stack(addr: u64, len: u64, stack_base: u64, stack_size: u64) -> bool {
    stack_size != 0
        && addr < stack_base.wrapping_add(stack_size)
        && stack_base < addr.wrapping_add(len)
}

/// Clip a free query to the main stack, or replace it when `addr` lands inside.
pub fn clip_main_stack(addr: u64, info: &mut QueryView, stack_base: u64, stack_size: u64) {
    if stack_size == 0 {
        return;
    }
    let end = stack_base.wrapping_add(stack_size);
    if addr >= stack_base && addr < end {
        *info = QueryView {
            base: stack_base,
            size: stack_size,
            state: STATE_STACK,
            perm: PERM_READ_WRITE,
        };
        return;
    }
    if info.state != STATE_FREE {
        return;
    }
    let mut lo = info.base;
    let mut hi = info.base.wrapping_add(info.size);
    if end <= addr && end > lo {
        lo = end;
    }
    if stack_base > addr && stack_base < hi {
        hi = stack_base;
    }
    info.base = lo;
    info.size = hi.wrapping_sub(lo);
}

impl crate::Kernel {
    pub(crate) fn main_stack(&self) -> Option<GuestSpan> {
        self.threads.main_stack
    }

    pub fn finish_query(&self, addr: u64, mut info: QueryView) -> QueryView {
        if let Some(stack) = self.main_stack() {
            clip_main_stack(addr, &mut info, stack.base, stack.size);
        }
        info
    }

    pub(crate) fn overlaps_main(&self, addr: u64, len: u64) -> bool {
        self.main_stack()
            .is_some_and(|stack| overlaps_main_stack(addr, len, stack.base, stack.size))
    }
}
