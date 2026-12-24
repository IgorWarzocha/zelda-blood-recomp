//! Safe Rust wrapper around Blood `cfg` (text, INI, FSR presets, resolution math).

use crate::{check_trap, ensure_thread};

pub const FLOAT_NONE: i32 = 0;
pub const FLOAT_FINITE: i32 = 1;
pub const FLOAT_POS_INF: i32 = 2;
pub const FLOAT_NEG_INF: i32 = 3;
pub const FLOAT_NAN: i32 = 4;

pub const FSR_OFF: i32 = 0;
pub const FSR_NATIVE: i32 = 1;
pub const FSR_QUALITY: i32 = 2;
pub const FSR_BALANCED: i32 = 3;
pub const FSR_PERFORMANCE: i32 = 4;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct IniRow {
    pub key_lo: u32,
    pub key_hi: u32,
    pub val_lo: u32,
    pub val_hi: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct ResDecision {
    pub ow: u32,
    pub oh: u32,
    pub sw: u32,
    pub sh: u32,
    pub scene_set: u32,
    pub oot: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct PublishOut {
    pub scene_w: f32,
    pub scene_h: f32,
    pub aspect: f32,
    pub output_on: u32,
    pub scene_on: u32,
    pub aspect_on: u32,
}

const _: () = {
    assert!(std::mem::size_of::<IniRow>() == 16);
    assert!(std::mem::align_of::<IniRow>() == 4);
    assert!(std::mem::size_of::<ResDecision>() == 24);
    assert!(std::mem::align_of::<ResDecision>() == 4);
    assert!(std::mem::size_of::<PublishOut>() == 24);
    assert!(std::mem::align_of::<PublishOut>() == 4);
};

unsafe extern "C" {
    fn zb_cfg_skip_space(s_ptr: *const u8, s_len: usize) -> u64;
    fn zb_cfg_parse_i32_full(s_ptr: *const u8, s_len: usize, out_val: *mut i32) -> i64;
    fn zb_cfg_scan_f64_prefix(
        s_ptr: *const u8,
        s_len: usize,
        out_start: *mut u64,
        out_end: *mut u64,
    ) -> i32;
    fn zb_cfg_trim_bounds(
        text_ptr: *const u8,
        text_len: usize,
        out_lo: *mut u64,
        out_hi: *mut u64,
    );
    fn zb_cfg_has_crlf(text_ptr: *const u8, text_len: usize) -> u32;
    fn zb_cfg_norm_file_key(
        src_ptr: *const u8,
        src_len: usize,
        dst_ptr: *mut u8,
        dst_len: usize,
    ) -> u64;
    fn zb_cfg_parse_ini_row(line_ptr: *const u8, line_len: usize, out: *mut IniRow) -> i64;
    fn zb_cfg_line_key_bounds(
        text_ptr: *const u8,
        text_len: usize,
        comment: u32,
        out_lo: *mut u64,
        out_hi: *mut u64,
    ) -> i64;
    fn zb_cfg_line_section_bounds(
        text_ptr: *const u8,
        text_len: usize,
        out_lo: *mut u64,
        out_hi: *mut u64,
    ) -> i64;
    fn zb_cfg_fsr_preset_parse(s_ptr: *const u8, s_len: usize) -> i32;
    fn zb_cfg_fsr_preset_scene(preset: i32, w: *mut u32, h: *mut u32) -> i32;
    fn zb_cfg_parse_accepted_res(
        s_ptr: *const u8,
        s_len: usize,
        out_w: *mut u32,
        out_h: *mut u32,
    ) -> i32;
    fn zb_cfg_is_16x9(w: u32, h: u32) -> u32;
    fn zb_cfg_decide_totk(
        ow: u32,
        oh: u32,
        scale_pct: f64,
        has_scale: u32,
        out: *mut ResDecision,
    );
    fn zb_cfg_decide_oot(
        res_ptr: *const u8,
        res_len: usize,
        preset: i32,
        out: *mut ResDecision,
    ) -> i32;
    fn zb_cfg_publish_math(
        ow: u32,
        oh: u32,
        sw: u32,
        sh: u32,
        scene_set: u32,
        game_version: i32,
        out: *mut PublishOut,
    );
}

pub fn skip_space_idx(s: &[u8]) -> usize {
    if s.is_empty() {
        return 0;
    }
    ensure_thread();
    let idx = unsafe { zb_cfg_skip_space(s.as_ptr(), s.len()) };
    check_trap("zb_cfg_skip_space");
    idx as usize
}

pub fn parse_i32_full(s: &[u8]) -> Option<i32> {
    ensure_thread();
    let mut out = 0i32;
    let ok = unsafe { zb_cfg_parse_i32_full(s.as_ptr(), s.len(), &mut out) };
    check_trap("zb_cfg_parse_i32_full");
    (ok == 1).then_some(out)
}

pub fn scan_f64_prefix(s: &[u8]) -> (i32, usize, usize) {
    if s.is_empty() {
        return (FLOAT_NONE, 0, 0);
    }
    ensure_thread();
    let mut start = 0u64;
    let mut end = 0u64;
    let kind = unsafe { zb_cfg_scan_f64_prefix(s.as_ptr(), s.len(), &mut start, &mut end) };
    check_trap("zb_cfg_scan_f64_prefix");
    (kind, start as usize, end as usize)
}

pub fn trim_bounds(text: &[u8]) -> (usize, usize) {
    if text.is_empty() {
        return (0, 0);
    }
    ensure_thread();
    let mut lo = 0u64;
    let mut hi = 0u64;
    unsafe { zb_cfg_trim_bounds(text.as_ptr(), text.len(), &mut lo, &mut hi) };
    check_trap("zb_cfg_trim_bounds");
    (lo as usize, hi as usize)
}

pub fn has_crlf(text: &[u8]) -> bool {
    if text.len() < 2 {
        return false;
    }
    ensure_thread();
    let rc = unsafe { zb_cfg_has_crlf(text.as_ptr(), text.len()) };
    check_trap("zb_cfg_has_crlf");
    rc != 0
}

pub fn norm_file_key(src: &[u8]) -> Vec<u8> {
    if src.is_empty() {
        return Vec::new();
    }
    ensure_thread();
    let mut dst = vec![0u8; src.len()];
    let len = unsafe { zb_cfg_norm_file_key(src.as_ptr(), src.len(), dst.as_mut_ptr(), dst.len()) };
    check_trap("zb_cfg_norm_file_key");
    dst.truncate(len as usize);
    dst
}

pub fn parse_ini_row(line: &[u8]) -> Option<IniRow> {
    if line.is_empty() {
        return None;
    }
    ensure_thread();
    let mut out = IniRow::default();
    let rc = unsafe { zb_cfg_parse_ini_row(line.as_ptr(), line.len(), &mut out) };
    check_trap("zb_cfg_parse_ini_row");
    (rc == 1).then_some(out)
}

pub fn line_key_bounds(text: &[u8], comment: bool) -> Option<(usize, usize)> {
    if text.is_empty() {
        return None;
    }
    ensure_thread();
    let mut lo = 0u64;
    let mut hi = 0u64;
    let rc = unsafe {
        zb_cfg_line_key_bounds(text.as_ptr(), text.len(), u32::from(comment), &mut lo, &mut hi)
    };
    check_trap("zb_cfg_line_key_bounds");
    (rc == 1).then_some((lo as usize, hi as usize))
}

pub fn line_section_bounds(text: &[u8]) -> Option<(usize, usize)> {
    if text.is_empty() {
        return None;
    }
    ensure_thread();
    let mut lo = 0u64;
    let mut hi = 0u64;
    let rc = unsafe { zb_cfg_line_section_bounds(text.as_ptr(), text.len(), &mut lo, &mut hi) };
    check_trap("zb_cfg_line_section_bounds");
    (rc == 1).then_some((lo as usize, hi as usize))
}

pub fn fsr_preset_parse(s: &[u8]) -> Option<i32> {
    ensure_thread();
    let rc = unsafe { zb_cfg_fsr_preset_parse(s.as_ptr(), s.len()) };
    check_trap("zb_cfg_fsr_preset_parse");
    (rc >= 0).then_some(rc)
}

pub fn fsr_preset_scene(preset: i32) -> Option<(u32, u32)> {
    ensure_thread();
    let mut w = 0u32;
    let mut h = 0u32;
    let rc = unsafe { zb_cfg_fsr_preset_scene(preset, &mut w, &mut h) };
    check_trap("zb_cfg_fsr_preset_scene");
    (rc == 1).then_some((w, h))
}

pub fn parse_accepted_res(s: &[u8]) -> Option<(u32, u32)> {
    if s.is_empty() {
        return None;
    }
    ensure_thread();
    let mut w = 0u32;
    let mut h = 0u32;
    let rc = unsafe { zb_cfg_parse_accepted_res(s.as_ptr(), s.len(), &mut w, &mut h) };
    check_trap("zb_cfg_parse_accepted_res");
    (rc == 1).then_some((w, h))
}

pub fn is_16x9(w: u32, h: u32) -> bool {
    ensure_thread();
    let rc = unsafe { zb_cfg_is_16x9(w, h) };
    check_trap("zb_cfg_is_16x9");
    rc != 0
}

pub fn decide_totk(ow: u32, oh: u32, scale_pct: Option<f64>) -> ResDecision {
    ensure_thread();
    let mut out = ResDecision::default();
    let (pct, has) = match scale_pct {
        Some(v) => (v, 1u32),
        None => (0.0, 0u32),
    };
    unsafe { zb_cfg_decide_totk(ow, oh, pct, has, &mut out) };
    check_trap("zb_cfg_decide_totk");
    out
}

pub fn decide_oot(res_text: &[u8], preset: i32) -> Result<ResDecision, i32> {
    ensure_thread();
    let mut out = ResDecision::default();
    let rc = unsafe { zb_cfg_decide_oot(res_text.as_ptr(), res_text.len(), preset, &mut out) };
    check_trap("zb_cfg_decide_oot");
    if rc == 0 { Ok(out) } else { Err(rc) }
}

pub fn publish_math(
    ow: u32,
    oh: u32,
    sw: u32,
    sh: u32,
    scene_set: bool,
    game_version: i32,
) -> PublishOut {
    ensure_thread();
    let mut out = PublishOut::default();
    unsafe { zb_cfg_publish_math(ow, oh, sw, sh, u32::from(scene_set), game_version, &mut out) };
    check_trap("zb_cfg_publish_math");
    out
}
