//! Safe Rust wrapper around the Blood `shader_banks` ABI v5 packing kernels.

use crate::{check_trap, ensure_thread};

pub const CBUF_COUNT: usize = 18;
pub const ROOT_WORDS: usize = 98;
pub const MEMORY_SPAN_WORDS: usize = 8;

pub const TBL_UNIFORM: u8 = 0;
pub const TBL_STORAGE: u8 = 1;
pub const TBL_TEXTURE: u8 = 2;
pub const TBL_SAMPLER: u8 = 3;
pub const TBL_IMAGE: u8 = 4;
pub const TBL_ROOT_BASE: u8 = 16;

pub const BANK_C0: u32 = 1;
pub const BANK_C2: u32 = 2;
pub const BANK_C17: u32 = 4;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ConstantUse {
    pub bank: u8,
    pub indexed: u8,
    pub _pad: u16,
    pub minimum_bytes: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ConstantBank {
    pub address: u64,
    pub bytes: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct Range {
    pub address: u64,
    pub size: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SsboHint {
    pub guest: u64,
    pub phys: u64,
    pub bytes: u32,
    pub access: u16,
    pub slot: u8,
    pub _pad: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct StorageEntry {
    pub binding: u32,
    pub tic: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BankRun {
    pub at: u32,
    pub table: u8,
    pub count: u8,
    pub _pad: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RootInputs {
    pub flags: u32,
    pub memory_count: u32,
    pub memory_address: u64,
    pub image_count: u32,
    pub alpha_reference: u32,
    pub image_address: u64,
    pub fault_address: u64,
    pub hint_address: u64,
    pub query_address: u64,
    pub tic_meta: u64,
    pub tsc_policy: u64,
    pub first_mesh_group: u32,
    pub hint_count: u32,
    pub image_pool_base: u32,
    pub image_pool_count: u32,
    pub sampler_pool_base: u32,
    pub sampler_pool_count: u32,
}

const _: () = {
    assert!(std::mem::size_of::<ConstantUse>() == 8);
    assert!(std::mem::align_of::<ConstantUse>() == 4);
    assert!(std::mem::size_of::<ConstantBank>() == 16);
    assert!(std::mem::align_of::<ConstantBank>() == 8);
    assert!(std::mem::size_of::<Range>() == 16);
    assert!(std::mem::align_of::<Range>() == 8);
    assert!(std::mem::size_of::<SsboHint>() == 24);
    assert!(std::mem::align_of::<SsboHint>() == 8);
    assert!(std::mem::size_of::<StorageEntry>() == 8);
    assert!(std::mem::align_of::<StorageEntry>() == 4);
    assert!(std::mem::size_of::<BankRun>() == 8);
    assert!(std::mem::align_of::<BankRun>() == 4);
    assert!(std::mem::size_of::<RootInputs>() == 96);
    assert!(std::mem::align_of::<RootInputs>() == 8);
};

unsafe extern "C" {
    fn zb_shader_read_prefixes(
        uses_ptr: *const ConstantUse,
        uses_len: usize,
        out_ptr: *mut u64,
        out_len: usize,
    );
    fn zb_shader_pack_ssbo_hints(
        slots_ptr: *const u8,
        slots_len: usize,
        dense_ptr: *const SsboHint,
        dense_len: usize,
        out_words_ptr: *mut u32,
        out_words_len: usize,
    ) -> u32;
    fn zb_shader_pack_storage_dir_static(
        entries_ptr: *mut StorageEntry,
        entries_len: usize,
        out_words_ptr: *mut u32,
        out_words_len: usize,
    ) -> i64;
    fn zb_shader_pack_storage_dir_runtime(
        bindings_ptr: *mut u32,
        bindings_len: usize,
        entries_ptr: *const StorageEntry,
        entries_len: usize,
        zero_addr: u64,
        out_words_ptr: *mut u32,
        out_words_len: usize,
    ) -> i64;
    fn zb_shader_encode_root_words(
        inp: *const RootInputs,
        constants_ptr: *const ConstantBank,
        constants_len: usize,
        out_words_ptr: *mut u32,
        out_words_len: usize,
    );
    fn zb_shader_pack_hints_and_root_words(
        slots_ptr: *const u8,
        slots_len: usize,
        dense_ptr: *const SsboHint,
        dense_len: usize,
        hint_words_ptr: *mut u32,
        hint_words_len: usize,
        inp: *const RootInputs,
        constants_ptr: *const ConstantBank,
        constants_len: usize,
        root_words_ptr: *mut u32,
        root_words_len: usize,
    ) -> u32;
    fn zb_shader_write_c0_graphics(
        dst_u32_ptr: *mut u32,
        dst_u32_len: usize,
        ubo_ptr: *const Range,
        ubo_len: usize,
        ssbo_ptr: *const Range,
        ssbo_len: usize,
        storage_byte: u32,
        launch_words_ptr: *const u32,
        launch_words_len: usize,
    ) -> i64;
    fn zb_shader_write_c2_handles(
        dst_u64_ptr: *mut u64,
        dst_u64_len: usize,
        tex0_ptr: *const u64,
        tex0_len: usize,
        images_ptr: *const u64,
        images_len: usize,
        samp0_ptr: *const u64,
        samp0_len: usize,
        samp1_ptr: *const u64,
        samp1_len: usize,
        samp2_ptr: *const u64,
        samp2_len: usize,
        samp3_ptr: *const u64,
        samp3_len: usize,
    );
    fn zb_shader_write_c17_roots(
        dst_u32_ptr: *mut u32,
        dst_u32_len: usize,
        r0_ptr: *const u32,
        r0_len: usize,
    );
    fn zb_shader_write_graphics_banks(
        mask: u32,
        c0_u32_ptr: *mut u32,
        c0_u32_len: usize,
        c2_u64_ptr: *mut u64,
        c2_u64_len: usize,
        c17_u32_ptr: *mut u32,
        c17_u32_len: usize,
        ubo_ptr: *const Range,
        ubo_len: usize,
        ssbo_ptr: *const Range,
        ssbo_len: usize,
        storage_byte: u32,
        launch_words_ptr: *const u32,
        launch_words_len: usize,
        tex0_ptr: *const u64,
        tex0_len: usize,
        images_ptr: *const u64,
        images_len: usize,
        samp0_ptr: *const u64,
        samp0_len: usize,
        samp1_ptr: *const u64,
        samp1_len: usize,
        samp2_ptr: *const u64,
        samp2_len: usize,
        samp3_ptr: *const u64,
        samp3_len: usize,
        r0_ptr: *const u32,
        r0_len: usize,
    ) -> i64;
    fn zb_shader_write_bank_runs(
        runs_ptr: *const BankRun,
        runs_len: usize,
        dst_ptr: *mut u8,
        dst_len: usize,
        ubo_ptr: *const Range,
        ubo_len: usize,
        ssbo_ptr: *const Range,
        ssbo_len: usize,
        tex0_ptr: *const u64,
        tex0_len: usize,
        tex1_ptr: *const u64,
        tex1_len: usize,
        tex2_ptr: *const u64,
        tex2_len: usize,
        tex3_ptr: *const u64,
        tex3_len: usize,
        samp0_ptr: *const u64,
        samp0_len: usize,
        samp1_ptr: *const u64,
        samp1_len: usize,
        samp2_ptr: *const u64,
        samp2_len: usize,
        samp3_ptr: *const u64,
        samp3_len: usize,
        images_ptr: *const u64,
        images_len: usize,
        r0_ptr: *const u32,
        r0_len: usize,
        r1_ptr: *const u32,
        r1_len: usize,
        r2_ptr: *const u32,
        r2_len: usize,
        r3_ptr: *const u32,
        r3_len: usize,
        r4_ptr: *const u32,
        r4_len: usize,
        r5_ptr: *const u32,
        r5_len: usize,
        r6_ptr: *const u32,
        r6_len: usize,
        r7_ptr: *const u32,
        r7_len: usize,
    ) -> i64;
}

#[inline]
pub fn read_prefixes(uses: &[ConstantUse], out: &mut [u64; CBUF_COUNT]) {
    ensure_thread();
    // SAFETY: Disjoint immutable `uses` and exclusive 18-element `out`.
    unsafe {
        zb_shader_read_prefixes(uses.as_ptr(), uses.len(), out.as_mut_ptr(), out.len());
    }
    crate::debug_check_trap("zb_shader_read_prefixes");
}

#[inline]
pub fn pack_ssbo_hints(
    slots: &[u8],
    dense: &[SsboHint],
    out_words: &mut [u32; 16 * MEMORY_SPAN_WORDS],
) -> Option<u32> {
    if slots.is_empty() || dense.is_empty() {
        return None;
    }
    ensure_thread();
    // SAFETY: Disjoint immutable inputs and exclusive 128-word output.
    let count = unsafe {
        zb_shader_pack_ssbo_hints(
            slots.as_ptr(),
            slots.len(),
            dense.as_ptr(),
            dense.len(),
            out_words.as_mut_ptr(),
            out_words.len(),
        )
    };
    crate::debug_check_trap("zb_shader_pack_ssbo_hints");
    (count != 0).then_some(count)
}

#[inline]
pub fn pack_storage_dir_static(
    entries: &mut [StorageEntry],
    out_words: &mut [u32],
) -> Option<usize> {
    ensure_thread();
    // SAFETY: Disjoint exclusive `entries` and `out_words`.
    let rc = unsafe {
        zb_shader_pack_storage_dir_static(
            entries.as_mut_ptr(),
            entries.len(),
            out_words.as_mut_ptr(),
            out_words.len(),
        )
    };
    check_trap("zb_shader_pack_storage_dir_static");
    (rc >= 0).then_some(rc as usize)
}

#[inline]
pub fn pack_storage_dir_runtime(
    bindings: &mut [u32],
    entries: &[StorageEntry],
    zero_addr: u64,
    out_words: &mut [u32],
) -> Option<usize> {
    ensure_thread();
    // SAFETY: Disjoint exclusive `bindings`/`out_words` and immutable `entries`.
    let rc = unsafe {
        zb_shader_pack_storage_dir_runtime(
            bindings.as_mut_ptr(),
            bindings.len(),
            entries.as_ptr(),
            entries.len(),
            zero_addr,
            out_words.as_mut_ptr(),
            out_words.len(),
        )
    };
    check_trap("zb_shader_pack_storage_dir_runtime");
    (rc >= 0).then_some(rc as usize)
}

#[inline]
pub fn encode_root_words(
    inp: &RootInputs,
    constants: &[ConstantBank; CBUF_COUNT],
    out_words: &mut [u32; ROOT_WORDS],
) {
    ensure_thread();
    // SAFETY: Disjoint immutable inputs and exclusive 98-word output.
    unsafe {
        zb_shader_encode_root_words(
            inp,
            constants.as_ptr(),
            constants.len(),
            out_words.as_mut_ptr(),
            out_words.len(),
        );
    }
    crate::debug_check_trap("zb_shader_encode_root_words");
}

#[inline]
pub fn pack_hints_and_root_words(
    slots: &[u8],
    dense: &[SsboHint],
    hint_words: &mut [u32; 16 * MEMORY_SPAN_WORDS],
    inp: &RootInputs,
    constants: &[ConstantBank; CBUF_COUNT],
    root_words: &mut [u32; ROOT_WORDS],
) -> Option<u32> {
    ensure_thread();
    // SAFETY: Disjoint immutable inputs and exclusive output buffers.
    let count = unsafe {
        zb_shader_pack_hints_and_root_words(
            slots.as_ptr(),
            slots.len(),
            dense.as_ptr(),
            dense.len(),
            hint_words.as_mut_ptr(),
            hint_words.len(),
            inp,
            constants.as_ptr(),
            constants.len(),
            root_words.as_mut_ptr(),
            root_words.len(),
        )
    };
    crate::debug_check_trap("zb_shader_pack_hints_and_root_words");
    (count != 0).then_some(count)
}

#[inline]
pub fn write_c0_graphics(
    dst_bytes: &mut [u8],
    ubo: &[Range],
    ssbo: &[Range],
    storage_byte: u32,
    launch_words: &[u32; 6],
) -> bool {
    debug_assert_eq!(dst_bytes.len() % 4, 0);
    debug_assert_eq!((dst_bytes.as_ptr() as usize) % 4, 0);
    debug_assert_eq!(storage_byte % 4, 0);
    ensure_thread();
    // SAFETY: Caller provides 4-byte-aligned C0 buffer of length 0x1000 (1024 u32s).
    let dst_u32 = unsafe {
        std::slice::from_raw_parts_mut(dst_bytes.as_mut_ptr().cast::<u32>(), dst_bytes.len() / 4)
    };
    let rc = unsafe {
        zb_shader_write_c0_graphics(
            dst_u32.as_mut_ptr(),
            dst_u32.len(),
            ubo.as_ptr(),
            ubo.len(),
            ssbo.as_ptr(),
            ssbo.len(),
            storage_byte,
            launch_words.as_ptr(),
            launch_words.len(),
        )
    };
    crate::debug_check_trap("zb_shader_write_c0_graphics");
    rc == 0
}

#[inline]
pub fn write_c2_handles(
    dst_bytes: &mut [u8],
    tex0: &[u64; 32],
    images: &[u64; 32],
    samplers: [&[u64; 32]; 4],
) {
    debug_assert_eq!(dst_bytes.len() % 8, 0);
    debug_assert_eq!((dst_bytes.as_ptr() as usize) % 8, 0);
    ensure_thread();
    // SAFETY: Caller provides 8-byte-aligned C2 buffer of length 0x568 (173 u64s).
    let dst_u64 = unsafe {
        std::slice::from_raw_parts_mut(dst_bytes.as_mut_ptr().cast::<u64>(), dst_bytes.len() / 8)
    };
    unsafe {
        zb_shader_write_c2_handles(
            dst_u64.as_mut_ptr(),
            dst_u64.len(),
            tex0.as_ptr(),
            tex0.len(),
            images.as_ptr(),
            images.len(),
            samplers[0].as_ptr(),
            samplers[0].len(),
            samplers[1].as_ptr(),
            samplers[1].len(),
            samplers[2].as_ptr(),
            samplers[2].len(),
            samplers[3].as_ptr(),
            samplers[3].len(),
        );
    }
    crate::debug_check_trap("zb_shader_write_c2_handles");
}

#[inline]
pub fn write_c17_roots(dst_bytes: &mut [u8], r0: &[u32; 64]) {
    debug_assert_eq!(dst_bytes.len() % 4, 0);
    debug_assert_eq!((dst_bytes.as_ptr() as usize) % 4, 0);
    ensure_thread();
    // SAFETY: Caller provides 4-byte-aligned C17 buffer of length 256 (64 u32s).
    let dst_u32 = unsafe {
        std::slice::from_raw_parts_mut(dst_bytes.as_mut_ptr().cast::<u32>(), dst_bytes.len() / 4)
    };
    unsafe {
        zb_shader_write_c17_roots(dst_u32.as_mut_ptr(), dst_u32.len(), r0.as_ptr(), r0.len());
    }
    crate::debug_check_trap("zb_shader_write_c17_roots");
}

#[inline]
#[allow(clippy::too_many_arguments)]
pub fn write_graphics_banks(
    mask: u32,
    c0_bytes: &mut [u8],
    c2_bytes: &mut [u8],
    c17_bytes: &mut [u8],
    ubo: &[Range],
    ssbo: &[Range],
    storage_byte: u32,
    launch_words: &[u32; 6],
    tex0: &[u64; 32],
    images: &[u64; 32],
    samplers: [&[u64; 32]; 4],
    r0: &[u32; 64],
) -> bool {
    debug_assert_eq!(c0_bytes.len() % 4, 0);
    debug_assert_eq!(c2_bytes.len() % 8, 0);
    debug_assert_eq!(c17_bytes.len() % 4, 0);
    debug_assert_eq!((c0_bytes.as_ptr() as usize) % 4, 0);
    debug_assert_eq!((c2_bytes.as_ptr() as usize) % 8, 0);
    debug_assert_eq!((c17_bytes.as_ptr() as usize) % 4, 0);
    debug_assert_eq!(storage_byte % 4, 0);
    ensure_thread();
    // SAFETY: Caller splits disjoint aligned slices from the 8-byte-aligned scratch buffer.
    let c0_u32 = unsafe {
        std::slice::from_raw_parts_mut(c0_bytes.as_mut_ptr().cast::<u32>(), c0_bytes.len() / 4)
    };
    let c2_u64 = unsafe {
        std::slice::from_raw_parts_mut(c2_bytes.as_mut_ptr().cast::<u64>(), c2_bytes.len() / 8)
    };
    let c17_u32 = unsafe {
        std::slice::from_raw_parts_mut(c17_bytes.as_mut_ptr().cast::<u32>(), c17_bytes.len() / 4)
    };
    let rc = unsafe {
        zb_shader_write_graphics_banks(
            mask,
            c0_u32.as_mut_ptr(),
            c0_u32.len(),
            c2_u64.as_mut_ptr(),
            c2_u64.len(),
            c17_u32.as_mut_ptr(),
            c17_u32.len(),
            ubo.as_ptr(),
            ubo.len(),
            ssbo.as_ptr(),
            ssbo.len(),
            storage_byte,
            launch_words.as_ptr(),
            launch_words.len(),
            tex0.as_ptr(),
            tex0.len(),
            images.as_ptr(),
            images.len(),
            samplers[0].as_ptr(),
            samplers[0].len(),
            samplers[1].as_ptr(),
            samplers[1].len(),
            samplers[2].as_ptr(),
            samplers[2].len(),
            samplers[3].as_ptr(),
            samplers[3].len(),
            r0.as_ptr(),
            r0.len(),
        )
    };
    crate::debug_check_trap("zb_shader_write_graphics_banks");
    rc == 0
}

#[inline]
#[allow(clippy::too_many_arguments)]
pub fn write_bank_runs(
    runs: &[BankRun],
    dst: &mut [u8],
    ubo: &[Range],
    ssbo: &[Range],
    textures: [&[u64]; 4],
    samplers: [&[u64]; 4],
    images: &[u64],
    roots: [&[u32]; 8],
) -> bool {
    if runs.is_empty() {
        return true;
    }
    ensure_thread();
    // SAFETY: Exclusive `dst` is disjoint from every immutable input slice.
    let rc = unsafe {
        zb_shader_write_bank_runs(
            runs.as_ptr(),
            runs.len(),
            dst.as_mut_ptr(),
            dst.len(),
            ubo.as_ptr(),
            ubo.len(),
            ssbo.as_ptr(),
            ssbo.len(),
            textures[0].as_ptr(),
            textures[0].len(),
            textures[1].as_ptr(),
            textures[1].len(),
            textures[2].as_ptr(),
            textures[2].len(),
            textures[3].as_ptr(),
            textures[3].len(),
            samplers[0].as_ptr(),
            samplers[0].len(),
            samplers[1].as_ptr(),
            samplers[1].len(),
            samplers[2].as_ptr(),
            samplers[2].len(),
            samplers[3].as_ptr(),
            samplers[3].len(),
            images.as_ptr(),
            images.len(),
            roots[0].as_ptr(),
            roots[0].len(),
            roots[1].as_ptr(),
            roots[1].len(),
            roots[2].as_ptr(),
            roots[2].len(),
            roots[3].as_ptr(),
            roots[3].len(),
            roots[4].as_ptr(),
            roots[4].len(),
            roots[5].as_ptr(),
            roots[5].len(),
            roots[6].as_ptr(),
            roots[6].len(),
            roots[7].as_ptr(),
            roots[7].len(),
        )
    };
    check_trap("zb_shader_write_bank_runs");
    rc == 0
}
