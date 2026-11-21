//! Cache accounting for owned allocations; never memory-access authority.
use std::mem::{align_of, size_of, size_of_val};
use std::sync::Arc;

/// Resource-free scalar inputs retained by an immutable native product.
/// Implementations own no guest target, descriptor authority or completion.
/// They may retain immutable native metadata backing independently of targets.
/// Report original allocation identities so shared inputs are counted once.
pub trait ScalarOwner: Send + Sync {
    fn visit_metadata(&self, visit: &mut dyn FnMut(usize, usize, usize) -> bool);
}

pub fn arc<T: ?Sized>(value: &Arc<T>) -> usize {
    2 * size_of::<usize>() + size_of_val(value.as_ref())
}

/// Conservative allocation bound for the standard library's 11-slot BTree
/// nodes (B=6, minimum five keys outside the root). Charge every possible node
/// as internal, including spare slots and edge pointers. Recheck this accounting
/// if Rust changes that layout; no runtime validity depends on this estimate.
/// Source: https://doc.rust-lang.org/src/alloc/collections/btree/node.rs.html
pub fn tree<K, V>(len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let node = 16
        + 12 * size_of::<usize>()
        + align_of::<K>()
        + align_of::<V>()
        + 11 * (size_of::<K>() + size_of::<V>());
    (len / 5 + 1).saturating_mul(node)
}
