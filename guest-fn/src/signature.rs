//! [`GuestFn`] and the synthetic host-function window.
//!
//! `runtime/host.h`: each host function is a `GuestFn` at `RT_HOSTFN_BASE + 16 * i`.

/// Lifted guest function or host function.
///
/// `C` is the guest register file (`Cpu` in `runtime/cpu.h`). The host ABI
/// takes one pointer and returns void: `typedef void (*GuestFn)(Cpu *)`.
///
/// A host function may clobber x0-x18, v0-v7, and v16-v31. It must preserve
/// x19-x29, SP, v8-v15, and tpidr. It returns with a C return. On entry, pc
/// is that function's synthetic address.
pub type GuestFn<C> = extern "C" fn(*mut C);

/// Base of the synthetic host-function window. `RT_HOSTFN_BASE`.
pub const RT_HOSTFN_BASE: u64 = 0x70_2000_0000;

/// Size of that window. One mebibyte. `RT_HOSTFN_SIZE`.
pub const RT_HOSTFN_SIZE: u64 = 0x10_0000;

/// Bytes between host-function addresses. `RT_HOSTFN_BASE + 16 * i`.
pub const RT_HOSTFN_STRIDE: u64 = 16;

/// Link value `rt_call` writes to x30. A guest jump here is fatal. `RT_RET_HOST`.
pub const RT_RET_HOST: u64 = 0x7020_0ff0_00;

/// `rt_call` accepts at most this many integer arguments. It does not use the stack.
pub const RT_CALL_MAX_ARGS: u8 = 8;

/// A host function must leave SP as it found it.
pub const HOST_FN_PRESERVES_SP: bool = true;

/// A host function must leave `Cpu.tpidr` as it found it.
pub const HOST_FN_PRESERVES_TPIDR: bool = true;

/// Synthetic address of host function `index`. `None` once the slot leaves the window.
pub const fn host_fn_address(index: u32) -> Option<u64> {
    let offset = RT_HOSTFN_STRIDE.wrapping_mul(index as u64);
    if offset >= RT_HOSTFN_SIZE {
        None
    } else {
        Some(RT_HOSTFN_BASE + offset)
    }
}
