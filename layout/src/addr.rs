//! Guest address and the 2 MiB alignment from `recomp/layout.py`.

/// Guest address. In the current runtime it equals the host address.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestAddr(u64);

impl GuestAddr {
    pub const fn new(addr: u64) -> Self {
        Self(addr)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// First module base (`recomp/layout.py` `FIRST_BASE`).
pub const FIRST_BASE: GuestAddr = GuestAddr::new(0x70_0000_0000);

/// Module bases are aligned to 2 MiB (`recomp/layout.py` `ALIGN`).
pub const ALIGN: u64 = 0x20_0000;

/// IPC buffers encode 39 address bits (`recomp/layout.py` `ADDRESS_LIMIT`).
///
/// The cursor after the last placed module may equal this value and must not pass it.
pub const ADDRESS_LIMIT: u64 = 1 << 39;

/// Round `value` up to a multiple of [`ALIGN`].
///
/// `None` when `value + ALIGN - 1` overflows `u64`.
pub const fn align_up(value: u64) -> Option<u64> {
    match value.checked_add(ALIGN - 1) {
        Some(sum) => Some(sum & !(ALIGN - 1)),
        None => None,
    }
}

const _: () = {
    assert!(ALIGN == 0x20_0000);
    assert!(ALIGN.is_power_of_two());
    assert!(FIRST_BASE.get() == 0x70_0000_0000);
    assert!(FIRST_BASE.get() % ALIGN == 0);
    assert!(FIRST_BASE.get() < ADDRESS_LIMIT);

    match align_up(0) {
        Some(v) => assert!(v == 0),
        None => panic!("align"),
    }
    match align_up(1) {
        Some(v) => assert!(v == ALIGN),
        None => panic!("align"),
    }
    match align_up(ALIGN) {
        Some(v) => assert!(v == ALIGN),
        None => panic!("align"),
    }
    match align_up(ALIGN + 1) {
        Some(v) => assert!(v == ALIGN * 2),
        None => panic!("align"),
    }
};
