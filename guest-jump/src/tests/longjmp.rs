//! `longjmp` resumes the newest live pc and sp, and leaves the chain on a miss.

use std::ptr::NonNull;

use crate::{GuestJumpChain, GuestPc, GuestSp, JumpError};

use super::support::{blank, chain_words, link_site, on_setjmp, HostBuf, HOST_BUF_BYTES};

#[test]
fn longjmp_miss_keeps_the_chain() {
    let mut chain = GuestJumpChain::default();
    let pc = GuestPc::new(0x2a);
    let sp = GuestSp::new(0x3b0);
    let err = unsafe { crate::longjmp(&mut chain, pc, sp) }.unwrap_err();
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
    unsafe {
        link_site(
            &mut chain,
            std::ptr::addr_of_mut!(node),
            buf_addr,
            0x2a,
            0x3b1,
        )
    };
    let before = chain_words(&chain);
    let rc = on_setjmp(buf.bytes.as_mut_ptr().cast(), || {
        let missed = unsafe { crate::longjmp(&mut chain, pc, sp) }.unwrap_err();
        assert_eq!(missed, JumpError::NoLiveContinuation { pc, sp });
        let other_pc = GuestPc::new(0x2b);
        let node_sp = GuestSp::new(0x3b1);
        let missed_pc = unsafe { crate::longjmp(&mut chain, other_pc, node_sp) }.unwrap_err();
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
    unsafe {
        link_site(
            &mut chain,
            std::ptr::addr_of_mut!(unrelated),
            0x1000,
            0x10,
            0x10,
        )
    };
    unsafe {
        link_site(
            &mut chain,
            std::ptr::addr_of_mut!(older_same),
            0x2000,
            0x20,
            0x20,
        )
    };
    unsafe {
        link_site(
            &mut chain,
            std::ptr::addr_of_mut!(matched),
            buf_addr,
            0x20,
            0x20,
        )
    };
    unsafe {
        link_site(
            &mut chain,
            std::ptr::addr_of_mut!(decoy),
            0x3000,
            0x20,
            0x21,
        )
    };

    let rc = on_setjmp(buf.bytes.as_mut_ptr().cast(), || {
        let resumed = unsafe { crate::longjmp(&mut chain, GuestPc::new(0x20), GuestSp::new(0x20)) };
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
