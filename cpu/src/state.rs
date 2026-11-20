//! Guest register file. Byte offsets match the comments and `_Static_assert`s in `runtime/cpu.h`.
//! Pointers are 8 bytes, which is the host ABI those offsets assume.
//!
//! `adds*`, `subs*`, `adc*`, `sbc*`, and `logic*` update `nzcv` the way those
//! helpers do. Carry-in for `adc*` and `sbc*` is `nzcv` bit 29. `adc` and `sbc`
//! do not write flags; `adcs` and `sbcs` do.

use crate::flag_local::{sbc32f, sbc64f};
use crate::flags::{
    Cond, adcs_flags32, adcs_flags64, add_flags32, add_flags64, logic_flags32, logic_flags64,
    sub_flags32, sub_flags64,
};

const V_OFFSET: usize = 512;
const PAD_START: usize = 360;

/// Register number in a 5-bit field. Indices wrap the way `tbl` and `ldm` mask them.
#[inline]
pub(crate) const fn reg_index(index: i32) -> usize {
    (index as u32 as usize) & 31
}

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
    pub gpu_operand_page: u64,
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
    assert!(offset_of!(Cpu, gpu_operand_page) == 352);
    assert!(offset_of!(Cpu, _pad) == PAD_START);
    assert!(offset_of!(Cpu, v) == V_OFFSET);

    assert!(size_of::<RtGuestJump>() == 32);
    assert!(offset_of!(RtGuestJump, host) == 0);
    assert!(offset_of!(RtGuestJump, previous) == 8);
    assert!(offset_of!(RtGuestJump, pc) == 16);
    assert!(offset_of!(RtGuestJump, sp) == 24);
};

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    /// Zeroed register file. Pointers are null. This is the C zero-initialiser.
    pub const fn new() -> Self {
        Self {
            x: [0; 32],
            sp: 0,
            pc: 0,
            nzcv: 0,
            tpidr: 0,
            tpidrro: 0,
            excl_addr: 0,
            excl_val: 0,
            thread: std::ptr::null_mut(),
            fpcr: 0,
            fpsr: 0,
            excl_val_hi: 0,
            guest_jumps: std::ptr::null_mut(),
            gpu_operand_page: 0,
            _pad: [0; V_OFFSET - PAD_START],
            v: [0; 32],
        }
    }

    /// `FLAG_N`.
    #[inline]
    pub const fn flag_n(&self) -> bool {
        (self.nzcv >> 31) & 1 != 0
    }

    /// `FLAG_Z`.
    #[inline]
    pub const fn flag_z(&self) -> bool {
        (self.nzcv >> 30) & 1 != 0
    }

    /// `FLAG_C`.
    #[inline]
    pub const fn flag_c(&self) -> bool {
        (self.nzcv >> 29) & 1 != 0
    }

    /// `FLAG_V`.
    #[inline]
    pub const fn flag_v(&self) -> bool {
        (self.nzcv >> 28) & 1 != 0
    }

    /// `COND_*` for the packed `nzcv` field.
    #[inline]
    pub const fn cond(&self, cc: Cond) -> bool {
        cc.eval(self.flag_n(), self.flag_z(), self.flag_c(), self.flag_v())
    }

    /// `adds64`.
    #[inline]
    pub fn adds64(&mut self, a: u64, b: u64) -> u64 {
        let (r, nz) = add_flags64(a, b);
        self.nzcv = nz;
        r
    }

    /// `adds32`.
    #[inline]
    pub fn adds32(&mut self, a: u32, b: u32) -> u32 {
        let (r, nz) = add_flags32(a, b);
        self.nzcv = nz;
        r
    }

    /// `subs64`.
    #[inline]
    pub fn subs64(&mut self, a: u64, b: u64) -> u64 {
        let (r, nz) = sub_flags64(a, b);
        self.nzcv = nz;
        r
    }

    /// `subs32`.
    #[inline]
    pub fn subs32(&mut self, a: u32, b: u32) -> u32 {
        let (r, nz) = sub_flags32(a, b);
        self.nzcv = nz;
        r
    }

    /// `logic64`. Carry and overflow are cleared.
    #[inline]
    pub fn logic64(&mut self, r: u64) -> u64 {
        self.nzcv = logic_flags64(r);
        r
    }

    /// `logic32`.
    #[inline]
    pub fn logic32(&mut self, r: u32) -> u32 {
        self.nzcv = logic_flags32(r);
        r
    }

    /// `adc64`. Reads the carry and does not write flags.
    #[inline]
    pub fn adc64(&self, a: u64, b: u64) -> u64 {
        a.wrapping_add(b).wrapping_add(u64::from(self.flag_c()))
    }

    /// `adc32`.
    #[inline]
    pub fn adc32(&self, a: u32, b: u32) -> u32 {
        a.wrapping_add(b).wrapping_add(u32::from(self.flag_c()))
    }

    /// `sbc64`.
    #[inline]
    pub fn sbc64(&self, a: u64, b: u64) -> u64 {
        sbc64f(self.flag_c(), a, b)
    }

    /// `sbc32`.
    #[inline]
    pub fn sbc32(&self, a: u32, b: u32) -> u32 {
        sbc32f(self.flag_c(), a, b)
    }

    /// `adcs64`.
    #[inline]
    pub fn adcs64(&mut self, a: u64, b: u64) -> u64 {
        let (r, nz) = adcs_flags64(self.flag_c(), a, b);
        self.nzcv = nz;
        r
    }

    /// `adcs32`.
    #[inline]
    pub fn adcs32(&mut self, a: u32, b: u32) -> u32 {
        let (r, nz) = adcs_flags32(self.flag_c(), a, b);
        self.nzcv = nz;
        r
    }

    /// `sbcs64`. Implemented as `adcs64(a, !b)`, as in the header.
    #[inline]
    pub fn sbcs64(&mut self, a: u64, b: u64) -> u64 {
        self.adcs64(a, !b)
    }

    /// `sbcs32`.
    #[inline]
    pub fn sbcs32(&mut self, a: u32, b: u32) -> u32 {
        self.adcs32(a, !b)
    }
}
