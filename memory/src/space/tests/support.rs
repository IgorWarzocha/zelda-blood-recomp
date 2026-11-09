use super::super::AddressSpace;
use crate::host::HostMap;
use crate::{
    ADDRESS_LIMIT, GuestAddr, GuestLayout, HOSTFN_BASE, HOSTFN_SIZE, KERNEL_BASE, PAGE_SIZE, Range,
};

pub(super) const MIB: u64 = 1 << 20;

pub(super) fn bare_at(base: u64, heap: u64, stack: u64, alias: u64, pool: u64) -> AddressSpace {
    let layout = GuestLayout {
        aslr: Range {
            base: GuestAddr::new(base),
            size: ADDRESS_LIMIT - base,
        },
        stack: Range {
            base: GuestAddr::new(stack),
            size: PAGE_SIZE,
        },
        heap: Range {
            base: GuestAddr::new(heap),
            size: 4 * MIB,
        },
        alias: Range {
            base: GuestAddr::new(alias),
            size: 4 * PAGE_SIZE,
        },
        kernel: Range {
            base: KERNEL_BASE,
            size: 64,
        },
        hostfn: Range {
            base: HOSTFN_BASE,
            size: HOSTFN_SIZE,
        },
        pool,
    };
    AddressSpace::bare(layout, 8 * MIB, alias, alias)
}

pub(super) struct Fixture {
    pub(super) space: AddressSpace,
    pub(super) heap: u64,
    pub(super) stack: u64,
    pub(super) alias: u64,
    pub(super) kernel: u64,
    pub(super) module: u64,
}

pub(super) fn claim(host: &mut HostMap, len: u64, watch: bool) -> u64 {
    let mut at = 0x2_0000_0000u64;
    for _ in 0..64 {
        let fits = at.checked_add(len).is_some_and(|end| end <= ADDRESS_LIMIT);
        if fits && host.reserve(at, len, watch).is_ok() {
            return at;
        }
        at = at.checked_add(0x4000_0000).expect("address walk");
    }
    panic!("no free virtual range of {len:#x} bytes");
}

pub(super) fn fixture() -> Fixture {
    let mut host = HostMap::default();
    // Claim one interval: parallel fixtures must not place a module into a
    // newly freed hole below their own ASLR base.
    let block = claim(&mut host, 16 * MIB, true);
    let alias = block + 8 * MIB;
    let kernel = block + 10 * MIB;
    let module = block + 12 * MIB;
    let layout = GuestLayout {
        aslr: Range {
            base: GuestAddr::new(block),
            size: ADDRESS_LIMIT - block,
        },
        stack: Range {
            base: GuestAddr::new(block),
            size: 2 * MIB,
        },
        heap: Range {
            base: GuestAddr::new(block + 2 * MIB),
            size: 4 * MIB,
        },
        alias: Range {
            base: GuestAddr::new(alias),
            size: 4 * PAGE_SIZE,
        },
        kernel: Range {
            base: GuestAddr::new(kernel),
            size: 128 * 1024,
        },
        hostfn: Range {
            base: HOSTFN_BASE,
            size: HOSTFN_SIZE,
        },
        pool: 1 << 30,
    };
    Fixture {
        space: AddressSpace::adopt(layout, 8 * MIB, module, module + 2 * PAGE_SIZE, host),
        heap: block + 2 * MIB,
        stack: block,
        alias,
        kernel,
        module,
    }
}

pub(super) fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|index| (index * 17 + 3) as u8).collect()
}
