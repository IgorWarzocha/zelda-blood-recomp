//! Safe Rust wrapper around Blood `rt_module` (LZ4, NSO0, MOD0/ELF64 relocator).

use crate::{check_trap, ensure_thread};

pub const LAY_OK: i32 = 0;
pub const LAY_EMPTY: i32 = 1;
pub const LAY_DUPLICATE: i32 = 2;
pub const LAY_OUT_OF_ORDER: i32 = 3;
pub const LAY_UNALIGNED_BASE: i32 = 4;
pub const LAY_ZERO_SIZE: i32 = 5;
pub const LAY_ADDRESS_LIMIT: i32 = 6;
pub const LAY_OVERLAP: i32 = 7;

pub const NSO_OK: i64 = 0;
pub const NSO_ERR_TRUNCATED: i64 = -1;
pub const NSO_ERR_NOT_NSO: i64 = -2;
pub const NSO_ERR_IMAGE_END: i64 = -3;
pub const NSO_ERR_IMAGE_SIZE: i64 = -4;
pub const NSO_ERR_DATA_ALIGN: i64 = -5;
pub const NSO_ERR_SEG_ORDER: i64 = -6;
pub const NSO_ERR_SEG_FILE_BASE: i64 = -10;
pub const NSO_ERR_SEG_IMG_BASE: i64 = -20;
pub const NSO_ERR_LZ4_BASE: i64 = -30;

pub const ELF_OK: i64 = 0;
pub const ELF_ERR_MISSING_MOD0: i64 = -1;
pub const ELF_ERR_DYNAMIC: i64 = -2;
pub const ELF_ERR_SYMBOL_NAME: i64 = -3;

pub const REL_OK: i32 = 0;
pub const REL_ERR_BOUNDS: i32 = 1;
pub const REL_ERR_TYPE: i32 = 2;
pub const REL_ERR_SYM_INDEX: i32 = 3;
pub const REL_ERR_UNRESOLVED: i32 = 4;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct LayoutSpec {
    pub base: u64,
    pub size: u64,
    pub ordinal: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct LayoutErr {
    pub code: i32,
    pub index: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct NsoInfo {
    pub image_size: u64,
    pub text_end: u64,
    pub data_off: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct DynamicInfo {
    pub symtab: u64,
    pub strtab: u64,
    pub nsyms: u64,
    pub rela: u64,
    pub rela_count: u64,
    pub jmprel: u64,
    pub jmprel_count: u64,
    pub relr: u64,
    pub relr_count: u64,
    pub init: u64,
    pub init_array: u64,
    pub init_array_size: u64,
    pub has_init: u32,
    pub has_init_array: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct SymEntry {
    pub name_off: u64,
    pub value: u64,
    pub name_len: u32,
    pub info: u8,
    pub _pad: u8,
    pub shndx: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct RelocErr {
    pub code: i32,
    pub reloc_type: u32,
    pub index: u64,
    pub offset: u64,
    pub symbol: u32,
    pub _pad: u32,
}

const _: () = {
    assert!(std::mem::size_of::<LayoutSpec>() == 24);
    assert!(std::mem::align_of::<LayoutSpec>() == 8);
    assert!(std::mem::size_of::<LayoutErr>() == 8);
    assert!(std::mem::align_of::<LayoutErr>() == 4);
    assert!(std::mem::size_of::<NsoInfo>() == 24);
    assert!(std::mem::align_of::<NsoInfo>() == 8);
    assert!(std::mem::size_of::<DynamicInfo>() == 104);
    assert!(std::mem::align_of::<DynamicInfo>() == 8);
    assert!(std::mem::size_of::<SymEntry>() == 24);
    assert!(std::mem::align_of::<SymEntry>() == 8);
    assert!(std::mem::size_of::<RelocErr>() == 32);
    assert!(std::mem::align_of::<RelocErr>() == 8);
};

unsafe extern "C" {
    fn zb_rt_lz4_decompress(
        src_ptr: *const u8,
        src_len: usize,
        dst_ptr: *mut u8,
        dst_len: usize,
    ) -> i64;
    fn zb_rt_validate_layout(
        entries_ptr: *const LayoutSpec,
        entries_len: usize,
        err: *mut LayoutErr,
    ) -> i64;
    fn zb_rt_nso_probe(
        raw_ptr: *const u8,
        raw_len: usize,
        layout_size: u64,
        info: *mut NsoInfo,
    ) -> i64;
    fn zb_rt_nso_place(
        raw_ptr: *const u8,
        raw_len: usize,
        image_ptr: *mut u8,
        image_len: usize,
    ) -> i64;
    fn zb_rt_parse_dynamic(
        image_ptr: *const u8,
        image_len: usize,
        out: *mut DynamicInfo,
        err_idx: *mut u64,
    ) -> i64;
    fn zb_rt_read_symbols(
        image_ptr: *const u8,
        image_len: usize,
        dyn_info: *const DynamicInfo,
        out_ptr: *mut SymEntry,
        out_len: usize,
    ) -> i64;
    fn zb_rt_apply_rela_table(
        image_ptr: *mut u8,
        image_len: usize,
        base: u64,
        data_off: u64,
        table_off: u64,
        count: u64,
        syms_len: u64,
        resolved_ptr: *const u64,
        resolved_len: usize,
        resolved_kind_ptr: *const u8,
        resolved_kind_len: usize,
        err: *mut RelocErr,
    ) -> i64;
    fn zb_rt_apply_relr(
        image_ptr: *mut u8,
        image_len: usize,
        base: u64,
        data_off: u64,
        relr_off: u64,
        relr_count: u64,
        err: *mut RelocErr,
    ) -> i64;
    fn zb_rt_check_nnmain_identity(
        image_ptr: *const u8,
        image_len: usize,
        table_off: u64,
        count: u64,
        syms_ptr: *const SymEntry,
        syms_len: usize,
        expected: u64,
        err_off: *mut u64,
        err_actual: *mut u64,
    ) -> i64;
    fn zb_rt_ctor_flag(
        image_ptr: *const u8,
        image_len: usize,
        base: u64,
        init_off: u64,
        has_init: u32,
        data_off: u64,
        size: u64,
        out_flag: *mut u64,
    ) -> i64;
}

pub fn lz4_decompress(src: &[u8], dst: &mut [u8]) -> Option<usize> {
    ensure_thread();
    let rc = unsafe { zb_rt_lz4_decompress(src.as_ptr(), src.len(), dst.as_mut_ptr(), dst.len()) };
    check_trap("zb_rt_lz4_decompress");
    (rc >= 0).then_some(rc as usize)
}

pub fn validate_layout(entries: &[LayoutSpec]) -> Result<(), LayoutErr> {
    ensure_thread();
    let mut err = LayoutErr::default();
    let rc = unsafe { zb_rt_validate_layout(entries.as_ptr(), entries.len(), &mut err) };
    check_trap("zb_rt_validate_layout");
    if rc == 0 { Ok(()) } else { Err(err) }
}

pub fn nso_probe(raw: &[u8], layout_size: u64) -> Result<NsoInfo, (i64, NsoInfo)> {
    ensure_thread();
    let mut info = NsoInfo::default();
    let rc = unsafe { zb_rt_nso_probe(raw.as_ptr(), raw.len(), layout_size, &mut info) };
    check_trap("zb_rt_nso_probe");
    if rc == NSO_OK {
        Ok(info)
    } else {
        Err((rc, info))
    }
}

pub fn nso_place(raw: &[u8], image: &mut [u8]) -> Result<(), i64> {
    ensure_thread();
    let rc = unsafe { zb_rt_nso_place(raw.as_ptr(), raw.len(), image.as_mut_ptr(), image.len()) };
    check_trap("zb_rt_nso_place");
    if rc == NSO_OK { Ok(()) } else { Err(rc) }
}

pub fn parse_dynamic(image: &[u8]) -> Result<DynamicInfo, (i64, u64)> {
    ensure_thread();
    let mut info = DynamicInfo::default();
    let mut err_idx = 0u64;
    let rc = unsafe { zb_rt_parse_dynamic(image.as_ptr(), image.len(), &mut info, &mut err_idx) };
    check_trap("zb_rt_parse_dynamic");
    if rc == ELF_OK {
        Ok(info)
    } else {
        Err((rc, err_idx))
    }
}

pub fn read_symbols(image: &[u8], dyn_info: &DynamicInfo) -> Option<Vec<SymEntry>> {
    ensure_thread();
    let mut out = vec![SymEntry::default(); dyn_info.nsyms as usize];
    let rc = unsafe {
        zb_rt_read_symbols(
            image.as_ptr(),
            image.len(),
            dyn_info,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    check_trap("zb_rt_read_symbols");
    (rc >= 0).then_some(out)
}

#[allow(clippy::too_many_arguments)]
pub fn apply_rela_table(
    image: &mut [u8],
    base: u64,
    data_off: u64,
    table_off: u64,
    count: u64,
    syms_len: u64,
    resolved: &[u64],
    resolved_kind: &[u8],
) -> Result<(), RelocErr> {
    if count == 0 {
        return Ok(());
    }
    ensure_thread();
    let mut err = RelocErr::default();
    let rc = unsafe {
        zb_rt_apply_rela_table(
            image.as_mut_ptr(),
            image.len(),
            base,
            data_off,
            table_off,
            count,
            syms_len,
            resolved.as_ptr(),
            resolved.len(),
            resolved_kind.as_ptr(),
            resolved_kind.len(),
            &mut err,
        )
    };
    check_trap("zb_rt_apply_rela_table");
    if rc == 0 { Ok(()) } else { Err(err) }
}

pub fn apply_relr(
    image: &mut [u8],
    base: u64,
    data_off: u64,
    relr_off: u64,
    relr_count: u64,
) -> Result<(), RelocErr> {
    if relr_count == 0 {
        return Ok(());
    }
    ensure_thread();
    let mut err = RelocErr::default();
    let rc = unsafe {
        zb_rt_apply_relr(
            image.as_mut_ptr(),
            image.len(),
            base,
            data_off,
            relr_off,
            relr_count,
            &mut err,
        )
    };
    check_trap("zb_rt_apply_relr");
    if rc == 0 { Ok(()) } else { Err(err) }
}

pub fn check_nnmain_identity(
    image: &[u8],
    table_off: u64,
    count: u64,
    syms: &[SymEntry],
    expected: u64,
) -> Result<u64, (i64, u64, u64)> {
    if count == 0 {
        return Ok(0);
    }
    ensure_thread();
    let mut err_off = 0u64;
    let mut err_actual = 0u64;
    let rc = unsafe {
        zb_rt_check_nnmain_identity(
            image.as_ptr(),
            image.len(),
            table_off,
            count,
            syms.as_ptr(),
            syms.len(),
            expected,
            &mut err_off,
            &mut err_actual,
        )
    };
    check_trap("zb_rt_check_nnmain_identity");
    if rc >= 0 {
        Ok(rc as u64)
    } else {
        Err((rc, err_off, err_actual))
    }
}

pub fn ctor_flag(
    image: &[u8],
    base: u64,
    init: Option<u64>,
    data_off: u64,
    size: u64,
) -> Result<Option<u64>, ()> {
    let Some(init_off) = init else {
        return Ok(None);
    };
    ensure_thread();
    let mut flag = 0u64;
    let rc = unsafe {
        zb_rt_ctor_flag(
            image.as_ptr(),
            image.len(),
            base,
            init_off,
            1,
            data_off,
            size,
            &mut flag,
        )
    };
    check_trap("zb_rt_ctor_flag");
    match rc {
        1 => Ok(Some(flag)),
        0 => Ok(None),
        _ => Err(()),
    }
}
