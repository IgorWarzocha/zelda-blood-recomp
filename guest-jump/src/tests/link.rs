//! `link` publishes a setjmp site and replaces an earlier registration of it.

use std::ptr::NonNull;

use crate::{GuestJump, GuestJumpChain, GuestPc};

use super::support::{blank, chain_words, link_site};

#[test]
fn link_records_the_site_and_prepends_it() {
    let mut chain = GuestJumpChain::default();
    let mut older = blank();
    let mut newer = blank();
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(older), 0x41, 0x10, 0x100) };
    assert_eq!(chain_words(&chain), vec![(0x10, 0x100, 0x41)]);
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(newer), 0x42, 0x11, 0x110) };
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
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(older), 0x41, 0x10, 0x100) };
    unsafe {
        std::ptr::write_volatile(
            std::ptr::addr_of_mut!(fresh.previous),
            NonNull::new(std::ptr::addr_of_mut!(poison)),
        );
    }
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(fresh), 0x42, 0x11, 0x110) };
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
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(first), 0xa, 1, 10) };
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(middle), 0xb, 2, 20) };
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(newest), 0xc, 3, 30) };

    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(newest), 0xc2, 3, 31) };
    assert_eq!(
        chain_words(&chain),
        vec![(3, 31, 0xc2), (2, 20, 0xb), (1, 10, 0xa)]
    );

    let mut chain = GuestJumpChain::default();
    let mut first = blank();
    let mut middle = blank();
    let mut newest = blank();
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(first), 0xa, 1, 10) };
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(middle), 0xb, 2, 20) };
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(newest), 0xc, 3, 30) };
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(middle), 0xb2, 9, 90) };
    assert_eq!(
        chain_words(&chain),
        vec![(9, 90, 0xb2), (3, 30, 0xc), (1, 10, 0xa)]
    );

    let mut chain = GuestJumpChain::default();
    let mut first = blank();
    let mut middle = blank();
    let mut newest = blank();
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(first), 0xa, 1, 10) };
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(middle), 0xb, 2, 20) };
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(newest), 0xc, 3, 30) };
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(first), 0xa2, 8, 80) };
    assert_eq!(
        chain_words(&chain),
        vec![(8, 80, 0xa2), (3, 30, 0xc), (2, 20, 0xb)]
    );
}
