//! Safe Rust wrapper around the Blood `audio_dsp` kernels (ADPCM, biquad DF2T, AVX2 mix).

use crate::ensure_thread;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct AdpcmCursor {
    pub h1: i16,
    pub h2: i16,
    pub _pad: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct BiquadState {
    pub s1: f32,
    pub s2: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct BiquadDf1State {
    pub x1: f32,
    pub x2: f32,
    pub y1: f32,
    pub y2: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct BiquadCoeffs {
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
    pub _pad: f32,
}

const _: () = {
    assert!(std::mem::size_of::<AdpcmCursor>() == 8);
    assert!(std::mem::align_of::<AdpcmCursor>() == 4);
    assert!(std::mem::size_of::<BiquadState>() == 8);
    assert!(std::mem::align_of::<BiquadState>() == 4);
    assert!(std::mem::size_of::<BiquadDf1State>() == 16);
    assert!(std::mem::align_of::<BiquadDf1State>() == 4);
    assert!(std::mem::size_of::<BiquadCoeffs>() == 24);
    assert!(std::mem::align_of::<BiquadCoeffs>() == 4);
};

unsafe extern "C" {
    fn zb_adpcm_step_nibble(
        cursor: *mut AdpcmCursor,
        predictor: u8,
        packed: u8,
        coeffs_ptr: *const i16,
        coeffs_len: usize,
        sample_index: u64,
    ) -> i16;
    fn zb_adpcm_decode_frame(
        cursor: *mut AdpcmCursor,
        frame_ptr: *const u8,
        frame_len: usize,
        coeffs_ptr: *const i16,
        coeffs_len: usize,
        out_ptr: *mut i16,
        out_len: usize,
    );
    fn zb_biquad_apply_in_place(
        state: *mut BiquadState,
        coeffs: *const BiquadCoeffs,
        samples_ptr: *mut f32,
        samples_len: usize,
    );
    fn zb_biquad_df1_step(
        state: *mut BiquadDf1State,
        coeffs: *const BiquadCoeffs,
        x: f32,
    ) -> f32;
    fn zb_biquad_df1_step_4(
        states_ptr: *mut BiquadDf1State,
        states_len: usize,
        coeffs_ptr: *const BiquadCoeffs,
        coeffs_len: usize,
        inputs_ptr: *const f32,
        inputs_len: usize,
        outputs_ptr: *mut f32,
        outputs_len: usize,
    );
    fn zb_biquad_apply_into(
        state: *mut BiquadState,
        coeffs: *const BiquadCoeffs,
        input_ptr: *const f32,
        input_len: usize,
        output_ptr: *mut f32,
        output_len: usize,
    );
    fn zb_mix_accumulate_f32(
        dst_ptr: *mut f32,
        dst_len: usize,
        src_ptr: *const f32,
        src_len: usize,
        gain: f32,
    );
    fn zb_mix_accumulate_buses_f32(
        buf_ptr: *mut f32,
        buf_len: usize,
        src_ptr: *const f32,
        src_len: usize,
        gains_ptr: *const f32,
        gains_len: usize,
        gain_scale: f32,
        base_bus: u32,
        bus_count: u32,
        frame: u32,
        nbuf: u32,
    );
}

#[inline]
pub fn adpcm_step_nibble(
    cursor: &mut AdpcmCursor,
    predictor: u8,
    packed: u8,
    coeffs: &[i16; 16],
    sample_index: u64,
) -> i16 {
    ensure_thread();
    // SAFETY: Disjoint exclusive `cursor` and shared `coeffs` of length 16.
    let v = unsafe {
        zb_adpcm_step_nibble(
            cursor,
            predictor,
            packed,
            coeffs.as_ptr(),
            coeffs.len(),
            sample_index,
        )
    };
    crate::debug_check_trap("zb_adpcm_step_nibble");
    v
}

#[inline]
pub fn adpcm_decode_frame(
    cursor: &mut AdpcmCursor,
    frame: &[u8; 8],
    coeffs: &[i16; 16],
    out: &mut [i16; 14],
) {
    ensure_thread();
    // SAFETY: All slices are disjoint with exact statically checked lengths.
    unsafe {
        zb_adpcm_decode_frame(
            cursor,
            frame.as_ptr(),
            frame.len(),
            coeffs.as_ptr(),
            coeffs.len(),
            out.as_mut_ptr(),
            out.len(),
        );
    }
    crate::debug_check_trap("zb_adpcm_decode_frame");
}

#[inline]
pub fn biquad_apply_in_place(state: &mut BiquadState, coeffs: BiquadCoeffs, samples: &mut [f32]) {
    if samples.is_empty() {
        return;
    }
    ensure_thread();
    // SAFETY: Exclusive `state` and `samples`, immutable `coeffs`.
    unsafe {
        zb_biquad_apply_in_place(state, &coeffs, samples.as_mut_ptr(), samples.len());
    }
    crate::debug_check_trap("zb_biquad_apply_in_place");
}

#[inline]
pub fn biquad_df1_step(state: &mut BiquadDf1State, coeffs: &BiquadCoeffs, x: f32) -> f32 {
    ensure_thread();
    // SAFETY: Disjoint exclusive `state` and immutable `coeffs`.
    unsafe { zb_biquad_df1_step(state, coeffs, x) }
}

#[inline]
pub fn biquad_df1_step_4(
    states: &mut [BiquadDf1State; 4],
    coeffs: &[BiquadCoeffs; 4],
    inputs: &[f32; 4],
) -> [f32; 4] {
    ensure_thread();
    let mut outputs = [0.0f32; 4];
    // SAFETY: All four 4-element slices are disjoint and validly initialized.
    unsafe {
        zb_biquad_df1_step_4(
            states.as_mut_ptr(),
            states.len(),
            coeffs.as_ptr(),
            coeffs.len(),
            inputs.as_ptr(),
            inputs.len(),
            outputs.as_mut_ptr(),
            outputs.len(),
        );
    }
    crate::debug_check_trap("zb_biquad_df1_step_4");
    outputs
}

#[inline]
pub fn biquad_apply_into(
    state: &mut BiquadState,
    coeffs: BiquadCoeffs,
    input: &[f32],
    output: &mut [f32],
) {
    if input.is_empty() || output.is_empty() {
        return;
    }
    ensure_thread();
    // SAFETY: Exclusive `state` and `output`, immutable `coeffs` and `input`.
    unsafe {
        zb_biquad_apply_into(
            state,
            &coeffs,
            input.as_ptr(),
            input.len(),
            output.as_mut_ptr(),
            output.len(),
        );
    }
    crate::debug_check_trap("zb_biquad_apply_into");
}

#[inline]
pub fn mix_accumulate_f32(dst: &mut [f32], src: &[f32], gain: f32) {
    if gain == 0.0 || dst.is_empty() || src.is_empty() {
        return;
    }
    ensure_thread();
    // SAFETY: Exclusive `dst` and immutable `src` are disjoint by Rust borrow rules.
    unsafe {
        zb_mix_accumulate_f32(dst.as_mut_ptr(), dst.len(), src.as_ptr(), src.len(), gain);
    }
    crate::debug_check_trap("zb_mix_accumulate_f32");
}

#[inline]
pub fn mix_accumulate_buses_f32(
    buf: &mut [f32],
    src: &[f32],
    gains: &[f32],
    gain_scale: f32,
    base_bus: i32,
    bus_count: i32,
    frame: usize,
    nbuf: i32,
) {
    if gain_scale == 0.0 || base_bus < 0 || bus_count <= 0 || nbuf <= 0 || frame == 0 {
        return;
    }
    ensure_thread();
    // SAFETY: Exclusive `buf` and immutable `src`/`gains` are disjoint by Rust borrow rules.
    unsafe {
        zb_mix_accumulate_buses_f32(
            buf.as_mut_ptr(),
            buf.len(),
            src.as_ptr(),
            src.len(),
            gains.as_ptr(),
            gains.len(),
            gain_scale,
            base_bus as u32,
            bus_count as u32,
            frame as u32,
            nbuf as u32,
        );
    }
    crate::debug_check_trap("zb_mix_accumulate_buses_f32");
}
