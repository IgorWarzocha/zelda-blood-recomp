//! Owns host-frame continuations for guest `setjmp` and `longjmp`.
//!
//! A generated frame that calls guest `setjmp` keeps a [`GuestJump`] node and
//! a host `jmp_buf` in that frame. [`link`] publishes the node on the CPU
//! chain. [`longjmp`] selects the live node for a guest pc and sp and resumes
//! its host buffer. [`restore`] writes back the chain head saved on entry to
//! that frame, which generated code does on return.
//!
//! The lifted SDK owns the guest `jmp_buf` layout, PAC validation, register
//! restoration, and the nonzero result `longjmp` presents to `setjmp`.
//! `setjmp` itself runs in the generated frame.
//!
//! [`link`], [`longjmp`], and [`restore`] load and store the chain with
//! volatile accesses. That matches the `volatile` qualifiers on `RtGuestJump`
//! and `Cpu.guest_jumps`, which keep a registration defined across the host
//! jump back to `setjmp`.

use std::convert::Infallible;
use std::fmt;
use std::ptr::{self, NonNull};

/// Guest program counter. Longjmp matches this against the registration.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestPc(u64);

impl GuestPc {
    pub const fn new(pc: u64) -> Self {
        Self(pc)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Guest stack pointer captured from `Cpu.sp` when a site is linked.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestSp(u64);

impl GuestSp {
    pub const fn new(sp: u64) -> Self {
        Self(sp)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Host `jmp_buf` filled by `setjmp` in one generated frame.
///
/// Resume is `longjmp` of this buffer with value 1. This crate does not call
/// `setjmp`, and it does not modify the buffer after that call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostContinuation {
    buf: *mut (),
}

impl HostContinuation {
    /// `buf` points at the `jmp_buf` of the registering frame.
    pub const fn new(buf: *mut ()) -> Self {
        Self { buf }
    }

    pub const fn as_ptr(self) -> *mut () {
        self.buf
    }
}

/// One native frame registered for a guest `setjmp` site (`RtGuestJump`).
///
/// The node lives in the generated frame. Its address is the site. Linking
/// that same address again replaces the earlier registration. `previous` is
/// the older registration. The pc stored here is the return address of the
/// call (the `bl` site plus 4), which generated code also writes to `x30`.
///
/// Another `setjmp` may re-register a site and change this metadata. The pc
/// and sp must stay defined across `longjmp`. The C runtime marks the node
/// volatile for that reason.
#[derive(Debug, Eq, PartialEq)]
pub struct GuestJump {
    pub host: HostContinuation,
    pub previous: Option<NonNull<GuestJump>>,
    pub pc: GuestPc,
    pub sp: GuestSp,
}

/// `Cpu.guest_jumps`: the newest live registration, or none.
///
/// The C runtime marks this head volatile. A resume must observe the
/// registrations published by the frame `longjmp` returns to.
///
/// [`link`], [`longjmp`], [`restore`], and [`JumpBase::at_entry`] load and
/// store [`Self::head`] with volatile accesses. A [`JumpBase`] taken before
/// `setjmp` is the entry snapshot. Do not reuse one taken across `setjmp` as
/// the live head.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GuestJumpChain {
    pub head: Option<NonNull<GuestJump>>,
}

/// Chain head captured on entry to a generated frame that contains a `setjmp` site.
///
/// Generated code saves this before any link in the frame and writes it back
/// on return (`c->guest_jumps = jump_base`). That drop does not run on the
/// `longjmp` path. The matched registration stays live so the guest can jump
/// to it again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JumpBase {
    pub head: Option<NonNull<GuestJump>>,
}

impl JumpBase {
    /// Volatile load of the live head, matching `jump_base = c->guest_jumps`.
    pub fn at_entry(chain: &GuestJumpChain) -> Self {
        Self {
            head: load_head(chain),
        }
    }
}

/// Why a guest longjmp did not resume a frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JumpError {
    /// No live registration has this pc and sp. The C runtime calls `rt_fatal`
    /// with the same text. This crate returns the miss so the caller owns that
    /// fatal policy.
    NoLiveContinuation { pc: GuestPc, sp: GuestSp },
}

impl fmt::Display for JumpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JumpError::NoLiveContinuation { pc, sp } => write!(
                f,
                "guest longjmp: no live continuation at {:#x} with sp {:#x}",
                pc.get(),
                sp.get(),
            ),
        }
    }
}

impl std::error::Error for JumpError {}

/// `rt_guest_jump_link`.
///
/// Re-executing the same site unlinks that node, then publishes it at the
/// head with `host`, `pc`, and `sp`. `sp` is the CPU stack pointer at the link.
///
/// # Safety
///
/// `jump` must point at a live [`GuestJump`] that stays unmoved for as long as
/// it remains linked. Derive it from the node's place, for example with
/// `addr_of_mut!`, and do not use a Rust reference to that node while it is
/// linked. `chain` must be empty or an acyclic list of such nodes. Every node
/// already on the chain has its fields initialized. No Rust reference may
/// alias `jump` or any node on the chain for this call.
// Out of line so a caller's `setjmp` cannot sink these stores below itself.
#[inline(never)]
pub unsafe fn link(
    chain: &mut GuestJumpChain,
    jump: NonNull<GuestJump>,
    host: HostContinuation,
    pc: GuestPc,
    sp: GuestSp,
) {
    // Re-executing the same setjmp site replaces its earlier registration.
    let mut cursor = load_head(chain);
    let mut predecessor: Option<NonNull<GuestJump>> = None;
    while let Some(current) = cursor {
        if current == jump {
            let rest = unsafe { previous_of(current) };
            match predecessor {
                Some(pred) => unsafe { set_previous(pred, rest) },
                None => store_head(chain, rest),
            }
            break;
        }
        predecessor = Some(current);
        cursor = unsafe { previous_of(current) };
    }

    let published = load_head(chain);
    unsafe { store_site(jump, host, published, pc, sp) };
    store_head(chain, Some(jump));
}

/// `rt_guest_longjmp`.
///
/// Walk newest first. The first node whose pc and sp match becomes the head,
/// which discards newer registrations and leaves the match in place. Resume
/// that node's host buffer with value 1 and do not return. No match is
/// [`JumpError::NoLiveContinuation`]. A hit does not produce a value, so the
/// success type is [`Infallible`].
///
/// The C runtime calls `rt_fatal` on a miss. This function returns that miss
/// instead, with the same diagnostic text.
///
/// # Safety
///
/// `chain` must be empty or an acyclic list of live, initialized
/// [`GuestJump`] nodes, with no Rust reference aliasing them during the call.
/// On a match, that node's [`HostContinuation`] must be a `jmp_buf` filled by
/// `setjmp` in a frame that is still live. Resuming it abandons every frame
/// between that `setjmp` and this call without running destructors.
// Out of line so the head store is committed before the host `longjmp`.
#[inline(never)]
pub unsafe fn longjmp(
    chain: &mut GuestJumpChain,
    pc: GuestPc,
    sp: GuestSp,
) -> Result<Infallible, JumpError> {
    let mut cursor = load_head(chain);
    while let Some(current) = cursor {
        let (host, previous, node_pc, node_sp) = unsafe { load_site(current) };
        if node_pc == pc && node_sp == sp {
            // Discard registrations in the native frames being unwound. The
            // target remains live, so the guest may longjmp to it again.
            store_head(chain, Some(current));
            unsafe { resume_host(host) };
        }
        cursor = previous;
    }
    Err(JumpError::NoLiveContinuation { pc, sp })
}

/// Restore the chain head saved at frame entry.
///
/// Generated code does this on return (`c->guest_jumps = jump_base`). The
/// assignment leaves nodes in the returning frame unlinked because the head
/// no longer points at them. Their fields are not cleared. The store is
/// volatile so it is still emitted in a frame that has called `setjmp`.
pub fn restore(chain: &mut GuestJumpChain, base: JumpBase) {
    store_head(chain, base.head);
}

// Volatile loads and stores for `RtGuestJump` and `Cpu.guest_jumps`.
//
// A host `longjmp` returns to a `setjmp` the compiler may have treated as
// finished. These accesses keep the chain and the site metadata in memory
// across that return. `link` and `longjmp` stay out of line, so their stores
// finish before the caller's `setjmp` or the host jump. `restore` is the
// volatile store `c->guest_jumps = jump_base`.

fn load_head(chain: &GuestJumpChain) -> Option<NonNull<GuestJump>> {
    // `head` is live and aligned for this borrow. Every bit pattern of
    // `Option<NonNull<_>>` is a valid value.
    unsafe { ptr::read_volatile(ptr::addr_of!(chain.head)) }
}

fn store_head(chain: &mut GuestJumpChain, head: Option<NonNull<GuestJump>>) {
    // Exclusive borrow of an aligned `head`. The value written is a valid
    // `Option<NonNull<_>>`.
    unsafe { ptr::write_volatile(ptr::addr_of_mut!(chain.head), head) }
}

/// # Safety
///
/// `node` points at a live [`GuestJump`] with an initialized `previous` field.
unsafe fn previous_of(node: NonNull<GuestJump>) -> Option<NonNull<GuestJump>> {
    unsafe { ptr::read_volatile(ptr::addr_of!((*node.as_ptr()).previous)) }
}

/// # Safety
///
/// `node` points at a live [`GuestJump`].
unsafe fn set_previous(node: NonNull<GuestJump>, previous: Option<NonNull<GuestJump>>) {
    unsafe { ptr::write_volatile(ptr::addr_of_mut!((*node.as_ptr()).previous), previous) }
}

/// # Safety
///
/// `node` points at a live [`GuestJump`] that this call may write.
unsafe fn store_site(
    node: NonNull<GuestJump>,
    host: HostContinuation,
    previous: Option<NonNull<GuestJump>>,
    pc: GuestPc,
    sp: GuestSp,
) {
    let site = node.as_ptr();
    unsafe {
        // Same order as `rt_guest_jump_link`: host, previous, pc, sp.
        ptr::write_volatile(ptr::addr_of_mut!((*site).host), host);
        ptr::write_volatile(ptr::addr_of_mut!((*site).previous), previous);
        ptr::write_volatile(ptr::addr_of_mut!((*site).pc), pc);
        ptr::write_volatile(ptr::addr_of_mut!((*site).sp), sp);
    }
}

/// # Safety
///
/// `node` points at a live initialized [`GuestJump`].
unsafe fn load_site(
    node: NonNull<GuestJump>,
) -> (
    HostContinuation,
    Option<NonNull<GuestJump>>,
    GuestPc,
    GuestSp,
) {
    let site = node.as_ptr();
    unsafe {
        (
            ptr::read_volatile(ptr::addr_of!((*site).host)),
            ptr::read_volatile(ptr::addr_of!((*site).previous)),
            ptr::read_volatile(ptr::addr_of!((*site).pc)),
            ptr::read_volatile(ptr::addr_of!((*site).sp)),
        )
    }
}

/// Resume `host` with value 1. libc `longjmp` does not return.
///
/// # Safety
///
/// `host` must be a `jmp_buf` filled by `setjmp` in a frame that is still live.
unsafe fn resume_host(host: HostContinuation) -> ! {
    unsafe { host_longjmp(host.as_ptr(), 1) }
}

extern "C" {
    #[link_name = "longjmp"]
    fn host_longjmp(env: *mut (), val: i32) -> !;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hint::black_box;

    extern "C" {
        #[link_name = "setjmp"]
        fn host_setjmp(env: *mut ()) -> i32;
    }

    /// Larger than glibc `jmp_buf` (200 bytes, align 8 on x86_64).
    const HOST_BUF_BYTES: usize = 4096;

    #[repr(C, align(16))]
    struct HostBuf {
        bytes: [u8; HOST_BUF_BYTES],
    }

    fn blank() -> GuestJump {
        GuestJump {
            host: HostContinuation::new(std::ptr::null_mut()),
            previous: None,
            pc: GuestPc::new(0),
            sp: GuestSp::new(0),
        }
    }

    macro_rules! linked {
        ($chain:expr, $node:ident, $host:expr, $pc:expr, $sp:expr) => {{
            let jump = unsafe { NonNull::new_unchecked(std::ptr::addr_of_mut!($node)) };
            unsafe {
                link(
                    $chain,
                    jump,
                    HostContinuation::new($host as *mut ()),
                    GuestPc::new($pc),
                    GuestSp::new($sp),
                );
            }
        }};
    }

    fn chain_words(chain: &GuestJumpChain) -> Vec<(u64, u64, usize)> {
        let mut out = Vec::new();
        let mut cursor = unsafe { std::ptr::read_volatile(std::ptr::addr_of!(chain.head)) };
        for _ in 0..8 {
            let Some(node) = cursor else {
                return out;
            };
            let site = node.as_ptr();
            unsafe {
                let pc = std::ptr::read_volatile(std::ptr::addr_of!((*site).pc)).get();
                let sp = std::ptr::read_volatile(std::ptr::addr_of!((*site).sp)).get();
                let host =
                    std::ptr::read_volatile(std::ptr::addr_of!((*site).host)).as_ptr() as usize;
                cursor = std::ptr::read_volatile(std::ptr::addr_of!((*site).previous));
                out.push((pc, sp, host));
            }
        }
        panic!("guest jump chain is cyclic");
    }

    fn previous_ptr(node: &GuestJump) -> Option<NonNull<GuestJump>> {
        unsafe { std::ptr::read_volatile(std::ptr::addr_of!(node.previous)) }
    }

    /// Direct return is 0. A resume returns the value passed to `longjmp`.
    ///
    /// This calls the `setjmp` symbol. The generated C frame uses the `setjmp`
    /// macro, which is `_setjmp` on glibc and does not save the signal mask.
    /// `longjmp` resumes either buffer.
    #[inline(never)]
    fn on_setjmp(buf: *mut (), on_zero: impl FnOnce()) -> i32 {
        let rc = unsafe { host_setjmp(black_box(buf)) };
        if black_box(rc) == 0 {
            on_zero();
        }
        rc
    }

    #[test]
    fn link_records_the_site_and_prepends_it() {
        let mut chain = GuestJumpChain::default();
        let mut older = blank();
        let mut newer = blank();
        linked!(&mut chain, older, 0x41, 0x10, 0x100);
        assert_eq!(chain_words(&chain), vec![(0x10, 0x100, 0x41)]);
        linked!(&mut chain, newer, 0x42, 0x11, 0x110);
        assert_eq!(
            chain_words(&chain),
            vec![(0x11, 0x110, 0x42), (0x10, 0x100, 0x41)]
        );
    }

    #[test]
    fn link_ignores_a_stale_previous_on_a_new_site() {
        let mut chain = GuestJumpChain::default();
        let mut older = blank();
        let mut poison = GuestJump {
            pc: GuestPc::new(0x99),
            ..blank()
        };
        let mut fresh = blank();
        linked!(&mut chain, older, 0x41, 0x10, 0x100);
        unsafe {
            std::ptr::write_volatile(
                std::ptr::addr_of_mut!(fresh.previous),
                NonNull::new(std::ptr::addr_of_mut!(poison)),
            );
        }
        linked!(&mut chain, fresh, 0x42, 0x11, 0x110);
        assert_eq!(
            chain_words(&chain),
            vec![(0x11, 0x110, 0x42), (0x10, 0x100, 0x41)]
        );
    }

    #[test]
    fn relink_replaces_the_earlier_registration() {
        let mut chain = GuestJumpChain::default();
        let mut first = blank();
        let mut middle = blank();
        let mut newest = blank();
        linked!(&mut chain, first, 0xa, 1, 10);
        linked!(&mut chain, middle, 0xb, 2, 20);
        linked!(&mut chain, newest, 0xc, 3, 30);

        linked!(&mut chain, newest, 0xc2, 3, 31);
        assert_eq!(
            chain_words(&chain),
            vec![(3, 31, 0xc2), (2, 20, 0xb), (1, 10, 0xa)]
        );

        let mut chain = GuestJumpChain::default();
        let mut first = blank();
        let mut middle = blank();
        let mut newest = blank();
        linked!(&mut chain, first, 0xa, 1, 10);
        linked!(&mut chain, middle, 0xb, 2, 20);
        linked!(&mut chain, newest, 0xc, 3, 30);
        linked!(&mut chain, middle, 0xb2, 9, 90);
        assert_eq!(
            chain_words(&chain),
            vec![(9, 90, 0xb2), (3, 30, 0xc), (1, 10, 0xa)]
        );

        let mut chain = GuestJumpChain::default();
        let mut first = blank();
        let mut middle = blank();
        let mut newest = blank();
        linked!(&mut chain, first, 0xa, 1, 10);
        linked!(&mut chain, middle, 0xb, 2, 20);
        linked!(&mut chain, newest, 0xc, 3, 30);
        linked!(&mut chain, first, 0xa2, 8, 80);
        assert_eq!(
            chain_words(&chain),
            vec![(8, 80, 0xa2), (3, 30, 0xc), (2, 20, 0xb)]
        );
    }

    #[test]
    fn longjmp_miss_keeps_the_chain() {
        let mut chain = GuestJumpChain::default();
        let pc = GuestPc::new(0x2a);
        let sp = GuestSp::new(0x3b0);
        let err = unsafe { longjmp(&mut chain, pc, sp) }.unwrap_err();
        assert_eq!(err, JumpError::NoLiveContinuation { pc, sp });
        assert_eq!(
            err.to_string(),
            "guest longjmp: no live continuation at 0x2a with sp 0x3b0"
        );

        let mut buf = HostBuf {
            bytes: [0; HOST_BUF_BYTES],
        };
        let mut node = blank();
        let buf_addr = buf.bytes.as_mut_ptr() as usize;
        linked!(&mut chain, node, buf_addr, 0x2a, 0x3b1);
        let before = chain_words(&chain);
        let rc = on_setjmp(buf.bytes.as_mut_ptr().cast(), || {
            let missed = unsafe { longjmp(&mut chain, pc, sp) }.unwrap_err();
            assert_eq!(missed, JumpError::NoLiveContinuation { pc, sp });
            let other_pc = GuestPc::new(0x2b);
            let node_sp = GuestSp::new(0x3b1);
            let missed_pc = unsafe { longjmp(&mut chain, other_pc, node_sp) }.unwrap_err();
            assert_eq!(
                missed_pc,
                JumpError::NoLiveContinuation {
                    pc: other_pc,
                    sp: node_sp,
                }
            );
        });
        assert_eq!(rc, 0, "longjmp resumed a registration that does not match");
        assert_eq!(chain_words(&chain), before);
    }

    #[test]
    fn longjmp_resumes_the_newest_matching_pc_and_sp() {
        let mut chain = GuestJumpChain::default();
        let mut unrelated = blank();
        let mut older_same = blank();
        let mut matched = blank();
        let mut decoy = blank();
        let mut buf = HostBuf {
            bytes: [0; HOST_BUF_BYTES],
        };
        let buf_addr = buf.bytes.as_mut_ptr() as usize;
        linked!(&mut chain, unrelated, 0x1000, 0x10, 0x10);
        linked!(&mut chain, older_same, 0x2000, 0x20, 0x20);
        linked!(&mut chain, matched, buf_addr, 0x20, 0x20);
        linked!(&mut chain, decoy, 0x3000, 0x20, 0x21);

        let rc = on_setjmp(buf.bytes.as_mut_ptr().cast(), || {
            let resumed = unsafe { longjmp(&mut chain, GuestPc::new(0x20), GuestSp::new(0x20)) };
            if let Err(err) = resumed {
                panic!("longjmp missed the live registration: {err}");
            }
        });

        assert_eq!(rc, 1);
        let head = unsafe { std::ptr::read_volatile(std::ptr::addr_of!(chain.head)) };
        assert_eq!(head, NonNull::new(std::ptr::addr_of_mut!(matched)));
        assert_eq!(
            chain_words(&chain),
            vec![
                (0x20, 0x20, buf_addr),
                (0x20, 0x20, 0x2000),
                (0x10, 0x10, 0x1000),
            ]
        );
    }

    #[test]
    fn restore_writes_the_entry_head_and_leaves_node_links() {
        let mut chain = GuestJumpChain::default();
        let entry = JumpBase::at_entry(&chain);
        let mut first = blank();
        let mut second = blank();
        linked!(&mut chain, first, 0x11, 0x1, 0x1);
        linked!(&mut chain, second, 0x22, 0x2, 0x2);
        restore(&mut chain, entry);
        assert!(chain_words(&chain).is_empty());
        assert_eq!(
            previous_ptr(&second),
            NonNull::new(std::ptr::addr_of_mut!(first))
        );
        assert_eq!(previous_ptr(&first), None);

        let mut chain = GuestJumpChain::default();
        let mut base_node = blank();
        let mut extra = blank();
        linked!(&mut chain, base_node, 0x11, 0x1, 0x1);
        let saved = JumpBase::at_entry(&chain);
        linked!(&mut chain, extra, 0x22, 0x2, 0x2);
        restore(&mut chain, saved);
        assert_eq!(chain_words(&chain), vec![(0x1, 0x1, 0x11)]);
        assert_eq!(
            previous_ptr(&extra),
            NonNull::new(std::ptr::addr_of_mut!(base_node))
        );
    }
}
