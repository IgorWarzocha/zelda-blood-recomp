//! Host-side records only. The original lifted SDK owns the guest jmp_buf,
//! PAC checks, guest register restoration and the nonzero setjmp result.
use crate::services::{Control, fault};
use cpu::{Cpu, RtGuestJump};
use std::ptr;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Jump([u64; 8]);

impl Jump {
    pub const EMPTY: Self = Self([0; 8]);
}

// The old C declaration was volatile because setjmp could return twice. Keep
// that contract for the diagnostic mixed object link. Only assembly saves
// or restores a Jump; Rust neither observes its fields nor returns twice.
#[unsafe(no_mangle)]
unsafe extern "C" fn rt_guest_jump_link(
    c: *mut Cpu,
    jump: *mut RtGuestJump,
    host: *mut Jump,
    pc: u64,
) {
    let mut link = &raw mut (*c).guest_jumps;
    while !link.read_volatile().is_null() && link.read_volatile() != jump {
        link = &raw mut (*link.read_volatile()).previous;
    }
    if !link.read_volatile().is_null() {
        link.write_volatile((&raw const (*jump).previous).read_volatile());
    }
    jump.write_volatile(RtGuestJump {
        host: host.cast(),
        previous: (*c).guest_jumps,
        pc,
        sp: (*c).sp,
    });
    (*c).guest_jumps = jump;
}

pub unsafe fn restore(c: *mut Cpu) -> Control {
    let mut link = (*c).guest_jumps;
    while !link.is_null() {
        let record = link.read_volatile();
        if record.pc == (*c).pc && record.sp == (*c).sp {
            (*c).guest_jumps = link;
            return Control::Jump(record.host.cast());
        }
        link = record.previous;
    }
    fault(format_args!(
        "guest longjmp has no live continuation (sp {:#x})",
        (*c).sp
    ))
}

/// A native entry owns these records until its return, including through any
/// dispatched tail target. Slots are keyed by the instruction after the BL.
#[repr(C)]
struct Site {
    jump: Jump,
    link: RtGuestJump,
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bridge_cont_slot(
    cpu: *mut Cpu,
    slots: *mut Site,
    count: usize,
    resume: u64,
) -> *mut Jump {
    for i in 0..count {
        let slot = slots.add(i);
        if (*slot).link.pc == 0 || (*slot).link.pc == resume {
            rt_guest_jump_link(cpu, &raw mut (*slot).link, &raw mut (*slot).jump, resume);
            return &raw mut (*slot).jump;
        }
    }
    ptr::null_mut()
}

pub const SITE_BYTES: usize = size_of::<Site>();
