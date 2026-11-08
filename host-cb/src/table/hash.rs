//! `dispatch.c` `host_hash` and the table's index space.

/// `dispatch.c` `HOST_CAP`. Power of two.
pub const HOST_CALL_CAP: usize = 8192;

/// `rt_register_host` refuses once `g_nhost` reaches `HOST_CAP / 2`.
pub const HOST_CALL_LIMIT: usize = HOST_CALL_CAP / 2;

const _: () = {
    assert!(HOST_CALL_CAP.is_power_of_two());
    assert!(HOST_CALL_LIMIT * 2 == HOST_CALL_CAP);
    // `(addr >> 2) * 0x9E3779B97F4A7C15 >> 51`, wrapped to 64 bits. 13 bits.
    assert!(host_hash(0x70_2000_0000) == 5891);
    assert!(host_hash(0x7020_0000_30) == 1111);
    assert!(host_hash(0x7020_0156_40) == 1111);
    assert!(host_hash(0x7020_02d4_b0) == 1111);
};

/// `dispatch.c` `host_hash`. The top 13 bits of a wrapped 64-bit mix.
pub const fn host_hash(addr: u64) -> u32 {
    ((addr >> 2).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 51) as u32
}
