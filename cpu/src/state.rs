//! Guest register file. Byte offsets match the comments and `_Static_assert`s in `runtime/cpu.h`.
//! Pointers are 8 bytes, which is the host ABI those offsets assume.

const V_OFFSET: usize = 512;
const PAD_START: usize = 352;

/// Recompiled guest function. C: `void (*GuestFn)(Cpu *)`.
pub type GuestFn = extern "C" fn(*mut Cpu);

/// Host-frame link recorded on [`Cpu::guest_jumps`]. C: `RtGuestJump` in `runtime/guest_jump.h`.
///
/// `host` is the caller's `jmp_buf`. Linking and longjmp stay outside this crate.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RtGuestJump {
    pub host: *mut (),
    pub previous: *mut RtGuestJump,
    pub pc: u64,
    pub sp: u64,
}

/// Guest register file, 16-byte aligned, with `v` at byte 512.
///
/// Clone copies registers and the guest-jump pointer, not the frames it points at.
#[repr(C, align(16))]
#[derive(Clone, Debug)]
pub struct Cpu {
    pub x: [u64; 32],
    pub sp: u64,
    pub pc: u64,
    pub nzcv: u64,
    pub tpidr: u64,
    pub tpidrro: u64,
    pub excl_addr: u64,
    pub excl_val: u64,
    /// Runtime thread object. C: `void *`.
    pub thread: *mut (),
    pub fpcr: u64,
    pub fpsr: u64,
    pub excl_val_hi: u64,
    /// Live host frames for guest setjmp. C: `volatile struct RtGuestJump *`.
    pub guest_jumps: *mut RtGuestJump,
    pub _pad: [u8; V_OFFSET - PAD_START],
    pub v: [u128; 32],
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};

    assert!(size_of::<*mut ()>() == 8);
    assert!(align_of::<Cpu>() == 16);
    assert!(size_of::<Cpu>() == 1024);
    assert!(offset_of!(Cpu, x) == 0);
    assert!(offset_of!(Cpu, sp) == 256);
    assert!(offset_of!(Cpu, pc) == 264);
    assert!(offset_of!(Cpu, nzcv) == 272);
    assert!(offset_of!(Cpu, tpidr) == 280);
    assert!(offset_of!(Cpu, tpidrro) == 288);
    assert!(offset_of!(Cpu, excl_addr) == 296);
    assert!(offset_of!(Cpu, excl_val) == 304);
    assert!(offset_of!(Cpu, thread) == 312);
    assert!(offset_of!(Cpu, fpcr) == 320);
    assert!(offset_of!(Cpu, fpsr) == 328);
    assert!(offset_of!(Cpu, excl_val_hi) == 336);
    assert!(offset_of!(Cpu, guest_jumps) == 344);
    assert!(offset_of!(Cpu, _pad) == PAD_START);
    assert!(offset_of!(Cpu, v) == V_OFFSET);

    assert!(size_of::<RtGuestJump>() == 32);
    assert!(offset_of!(RtGuestJump, host) == 0);
    assert!(offset_of!(RtGuestJump, previous) == 8);
    assert!(offset_of!(RtGuestJump, pc) == 16);
    assert!(offset_of!(RtGuestJump, sp) == 24);
};
