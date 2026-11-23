use std::mem::offset_of;
use std::{
    ffi::c_char,
    ptr,
    sync::atomic::{AtomicU32, Ordering},
};

#[repr(C)]
pub struct PatchSet {
    name: *const c_char,
    env: *const c_char,
    default_on: u32,
}

#[repr(C)]
pub struct PatchTable {
    version: u32,
    count: u32,
    sets: *const PatchSet,
    page: u64,
    scene_set: u32,
    scene_offset: u32,
}

const _: () = {
    assert!(size_of::<PatchSet>() == 24);
    assert!(size_of::<PatchTable>() == 32);
    assert!(offset_of!(PatchTable, page) == 16);
};

unsafe extern "C" {
    // Produced by the exact manifest that emitted the linked guest entries.
    fn cg_patch_metadata() -> *const PatchTable;
    // This symbol names the first byte of max(1, count) writable bytes.
    static mut rt_patch_on: u8;
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cg_patch_table() -> *const PatchTable {
    cg_patch_metadata()
}

// The exclusive loader calls this before any guest worker enters.
#[unsafe(no_mangle)]
unsafe extern "C" fn cg_configure_patches(flags: *const u8, count: usize) -> i32 {
    let table = cg_patch_metadata();
    if table.is_null() || count != (*table).count as usize || (count != 0 && flags.is_null()) {
        return 0;
    }
    for i in 0..count {
        if flags.add(i).read() > 1 {
            return 0;
        }
    }
    if count != 0 {
        ptr::copy(flags, &raw mut rt_patch_on, count);
    }
    1
}

#[inline]
unsafe fn load<T: Copy>(address: u64) -> T {
    (address as *const T).read_unaligned()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rt_scene_projection_phase(
    manager: u64,
    view: u64,
    kind: u64,
    layout: *const u16,
) -> u64 {
    let l = &*layout.cast::<[u16; 8]>();
    let addr = |base: u64, i: usize| base.wrapping_add(u64::from(l[i]));
    // Keep direct guest mapping accesses and the original short-circuit order.
    if load::<u32>(addr(manager, 1)) != u32::from(l[0]) || load::<u64>(addr(manager, 2)) != view {
        return 0;
    }
    let companion = addr(view, 3);
    if load::<u8>(addr(companion, 4)) & 1 == 0 {
        return 0;
    }
    let first_kind = load::<u64>(addr(view, 5));
    let second_kind = load::<u64>(addr(companion, 5));
    if kind == 0
        || first_kind == 0
        || second_kind == 0
        || load::<u64>(addr(first_kind, 6)) != kind
        || load::<u64>(addr(second_kind, 6)) != kind
    {
        return 0;
    }
    let projection = addr(view, 7);
    if libc::memcmp(view as *const _, companion as *const _, 48) != 0
        || libc::memcmp(projection as *const _, addr(companion, 7) as *const _, 64) != 0
    {
        return 0;
    }
    // Only conventional symmetric perspective: P[3,2] = -1 and the
    // off-diagonal entries other than P[0,2]/P[1,2] are zero.
    for i in 0..16 {
        let word = load::<u32>(projection.wrapping_add(i * 4));
        if word & 0x7f800000 == 0x7f800000 || (matches!(i, 0 | 5) && (word == 0 || word >> 31 != 0))
        {
            return 0;
        }
        let invalid = match i {
            14 => word != 0xbf800000,
            0 | 5 | 10 | 11 => false,
            _ => word << 1 != 0,
        };
        if invalid {
            return 0;
        }
    }
    // Halton(2,3), 18 phases at Quality (8*(1920/1280)^2), packed
    // P02=-2*jx/1280 and P12=+2*jy/720 without changing guest FP state.
    const PHASES: [u64; 18] = [
        0xb9f2b9d600000000,
        0x39f2b9d639cccccd,
        0xba8d9712b9cccccd,
        0xb921d13a3a19999a,
        0x3a4a4588b94ccccd,
        0xba4a4588394ccccd,
        0x3921d13aba19999a,
        0x3a8d97123a333333,
        0xbaa88f47b8cccccd,
        0xb9bcc96e3999999a,
        0x3a14551fba000000,
        0xba801af83a000000,
        0xb857c1a2b999999a,
        0x3a653dbc38cccccd,
        0xba2f4d54ba333333,
        0x3986d9053a400000,
        0x3a9b132cb84ccccd,
        0xba9b132c39b33333,
    ];
    static SEQUENCE: AtomicU32 = AtomicU32::new(0);
    PHASES[SEQUENCE.fetch_add(1, Ordering::Relaxed) as usize % PHASES.len()]
}

// Compatibility for frozen generated chunks with FN_ENTER. New native
// entries do not need a disabled profiler branch.
#[unsafe(no_mangle)]
static g_fnprof: libc::c_int = 0;
