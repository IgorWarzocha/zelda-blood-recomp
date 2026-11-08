//! `restore` writes the entry head back and leaves node links in place.

use std::ptr::NonNull;

use crate::{GuestJumpChain, JumpBase};

use super::support::{blank, chain_words, link_site, previous_ptr};

#[test]
fn restore_writes_the_entry_head_and_leaves_node_links() {
    let mut chain = GuestJumpChain::default();
    let entry = JumpBase::at_entry(&chain);
    let mut first = blank();
    let mut second = blank();
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(first), 0x11, 0x1, 0x1) };
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(second), 0x22, 0x2, 0x2) };
    crate::restore(&mut chain, entry);
    assert!(chain_words(&chain).is_empty());
    assert_eq!(
        previous_ptr(&second),
        NonNull::new(std::ptr::addr_of_mut!(first))
    );
    assert_eq!(previous_ptr(&first), None);

    let mut chain = GuestJumpChain::default();
    let mut base_node = blank();
    let mut extra = blank();
    unsafe {
        link_site(
            &mut chain,
            std::ptr::addr_of_mut!(base_node),
            0x11,
            0x1,
            0x1,
        )
    };
    let saved = JumpBase::at_entry(&chain);
    unsafe { link_site(&mut chain, std::ptr::addr_of_mut!(extra), 0x22, 0x2, 0x2) };
    crate::restore(&mut chain, saved);
    assert_eq!(chain_words(&chain), vec![(0x1, 0x1, 0x11)]);
    assert_eq!(
        previous_ptr(&extra),
        NonNull::new(std::ptr::addr_of_mut!(base_node))
    );
}
