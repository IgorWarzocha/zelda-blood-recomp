//! Disjoint ownership of the immutable global recipe/source work list.

pub(in super::super) fn assigned_indices(
    total: usize,
    server_share: u8,
    remote: bool,
) -> Vec<usize> {
    (0..total)
        .filter(|index| (((index % 100) * 73) % 100 < usize::from(server_share)) == remote)
        .collect()
}
