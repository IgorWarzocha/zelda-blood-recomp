// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
use super::*;

/// film_grain_params() of section 5.9.30.
pub(super) fn film_grain_params(
    r: &mut BitReader<'_>,
    seq: &SequenceHeader,
    state: &RefState,
    h: &mut FrameHeader,
) -> Result<(), Error> {
    h.film_grain = FilmGrainParams::default();
    if !seq.film_grain_params_present || (!h.show_frame && !h.showable_frame) {
        return Ok(());
    }
    if !r.flag()? {
        return Ok(());
    }
    let grain_seed = r.f(16)? as u16;
    let update_grain = if h.frame_type == FrameType::Inter {
        r.flag()?
    } else {
        true
    };
    if !update_grain {
        let idx = r.f(3)? as u8;
        if !h.ref_frame_idx.contains(&idx) {
            return Err(Error::Invalid(
                "film_grain_params_ref_idx is not a reference",
            ));
        }
        let mut g = state.slots[usize::from(idx)].film_grain.clone();
        g.apply_grain = true;
        g.grain_seed = grain_seed;
        g.update_grain = false;
        g.film_grain_params_ref_idx = idx;
        h.film_grain = g;
        return Ok(());
    }
    let c = &seq.color_config;
    let g = &mut h.film_grain;
    g.apply_grain = true;
    g.grain_seed = grain_seed;
    g.update_grain = true;
    g.num_y_points = r.f(4)? as u8;
    if g.num_y_points > 14 {
        return Err(Error::Invalid("num_y_points above 14"));
    }
    for i in 0..usize::from(g.num_y_points) {
        g.point_y_value[i] = r.f(8)? as u8;
        g.point_y_scaling[i] = r.f(8)? as u8;
    }
    g.chroma_scaling_from_luma = !c.mono_chrome && r.flag()?;
    if c.mono_chrome
        || g.chroma_scaling_from_luma
        || (c.subsampling_x && c.subsampling_y && g.num_y_points == 0)
    {
        g.num_cb_points = 0;
        g.num_cr_points = 0;
    } else {
        g.num_cb_points = r.f(4)? as u8;
        if g.num_cb_points > 10 {
            return Err(Error::Invalid("num_cb_points above 10"));
        }
        for i in 0..usize::from(g.num_cb_points) {
            g.point_cb_value[i] = r.f(8)? as u8;
            g.point_cb_scaling[i] = r.f(8)? as u8;
        }
        g.num_cr_points = r.f(4)? as u8;
        if g.num_cr_points > 10 {
            return Err(Error::Invalid("num_cr_points above 10"));
        }
        for i in 0..usize::from(g.num_cr_points) {
            g.point_cr_value[i] = r.f(8)? as u8;
            g.point_cr_scaling[i] = r.f(8)? as u8;
        }
    }
    g.grain_scaling_minus_8 = r.f(2)? as u8;
    g.ar_coeff_lag = r.f(2)? as u8;
    let lag = usize::from(g.ar_coeff_lag);
    let num_pos_luma = 2 * lag * (lag + 1);
    let num_pos_chroma = if g.num_y_points != 0 {
        for i in 0..num_pos_luma {
            g.ar_coeffs_y_plus_128[i] = r.f(8)? as u8;
        }
        num_pos_luma + 1
    } else {
        num_pos_luma
    };
    if g.chroma_scaling_from_luma || g.num_cb_points != 0 {
        for i in 0..num_pos_chroma {
            g.ar_coeffs_cb_plus_128[i] = r.f(8)? as u8;
        }
    }
    if g.chroma_scaling_from_luma || g.num_cr_points != 0 {
        for i in 0..num_pos_chroma {
            g.ar_coeffs_cr_plus_128[i] = r.f(8)? as u8;
        }
    }
    g.ar_coeff_shift_minus_6 = r.f(2)? as u8;
    g.grain_scale_shift = r.f(2)? as u8;
    if g.num_cb_points != 0 {
        g.cb_mult = r.f(8)? as u8;
        g.cb_luma_mult = r.f(8)? as u8;
        g.cb_offset = r.f(9)? as u16;
    }
    if g.num_cr_points != 0 {
        g.cr_mult = r.f(8)? as u8;
        g.cr_luma_mult = r.f(8)? as u8;
        g.cr_offset = r.f(9)? as u16;
    }
    g.overlap_flag = r.flag()?;
    g.clip_to_restricted_range = r.flag()?;
    Ok(())
}
