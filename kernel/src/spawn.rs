//! Allocate a guest thread's TLR, TLS, handle, and id.

use crate::handle::HandleObject;
use crate::id::{AffinityMask, KernelError, Priority, ThreadId};
use crate::phase::{After, FiberRegs, Phase};
use crate::thread::{
    GuestThread, SchedState, THREAD_OBJECT_BYTES, TLR_BYTES, TLR_HANDLE, TLR_THREAD_OBJECT,
    TLS_BYTES, ThreadPrefix, Wait,
};

pub(crate) struct NewThread {
    pub entry: u64,
    pub arg: u64,
    pub stack_top: u64,
    pub priority: Priority,
    pub ideal: i32,
    pub affinity: AffinityMask,
    pub started: bool,
    pub is_main: bool,
}

impl crate::Kernel {
    pub(crate) fn kalloc(&mut self, size: u64, align: u64) -> u64 {
        let align = align.max(1);
        let base = self.bump.div_ceil(align) * align;
        self.bump = base + size;
        self.words.mark_readable(base, size);
        base
    }

    pub(crate) fn insert_thread(&mut self, spec: NewThread) -> Result<ThreadId, KernelError> {
        let tlr = self.kalloc(TLR_BYTES + THREAD_OBJECT_BYTES, TLR_BYTES);
        let tls = self.kalloc(TLS_BYTES, 16);
        let id = self.threads.next_id;
        self.threads.next_id = ThreadId::from_raw(id.raw() + 1);
        let handle = self.handles.insert(HandleObject::Thread(id))?;
        self.words.write_u32(tlr + TLR_HANDLE, handle.raw());
        self.words
            .write_u64(tlr + TLR_THREAD_OBJECT, tlr + TLR_BYTES);
        self.threads.insert(GuestThread {
            prefix: ThreadPrefix::default(),
            handle,
            id,
            entry: spec.entry,
            arg: spec.arg,
            stack_top: spec.stack_top,
            priority: spec.priority,
            ideal_core: spec.ideal,
            affinity: spec.affinity,
            started: spec.started,
            exited: false,
            closed: false,
            cancel_sync: false,
            is_main: spec.is_main,
            wait: Wait::default(),
            sched: SchedState::Off,
            current_core: None,
            core_seq: 0,
            tlr,
            tls,
            fiber: None,
            exit_pending: false,
            phase: Phase::Created,
            ctx: FiberRegs {
                sp: spec.stack_top,
                tpidr: tls,
                tpidrro: tlr,
                fpcr: 0,
                fpsr: 0,
            },
            after: After::None,
            ready: None,
            inflight: None,
            sync: None,
            deadline: None,
            woke: false,
            waker: 0,
            target: None,
            sleep_until: 0,
            waited_since: 0,
            ap_last: 0,
            in_svc: false,
            sw_head: 0,
            sw_t0: 0,
            sw_last: 0,
        });
        Ok(id)
    }
}
