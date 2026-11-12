// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
use super::*;
pub(super) fn quantization_params(
    r: &mut BitReader<'_>,
    seq: &SequenceHeader,
    h: &mut FrameHeader,
) -> Result<(), Error> {
    let c = &seq.color_config;
    let q = &mut h.quantization;
    q.base_q_idx = r.f(8)? as u8;
    q.delta_q_y_dc = r.delta_q()?;
    if c.num_planes() > 1 {
        q.diff_uv_delta = c.separate_uv_delta_q && r.flag()?;
        q.delta_q_u_dc = r.delta_q()?;
        q.delta_q_u_ac = r.delta_q()?;
        if q.diff_uv_delta {
            q.delta_q_v_dc = r.delta_q()?;
            q.delta_q_v_ac = r.delta_q()?;
        } else {
            q.delta_q_v_dc = q.delta_q_u_dc;
            q.delta_q_v_ac = q.delta_q_u_ac;
        }
    }
    q.using_qmatrix = r.flag()?;
    if q.using_qmatrix {
        q.qm_y = r.f(4)? as u8;
        q.qm_u = r.f(4)? as u8;
        q.qm_v = if c.separate_uv_delta_q {
            r.f(4)? as u8
        } else {
            q.qm_u
        };
    }
    Ok(())
}

pub(super) fn segmentation_params(r: &mut BitReader<'_>, h: &mut FrameHeader) -> Result<(), Error> {
    let primary_none = h.primary_ref_frame == PRIMARY_REF_NONE;
    let s = &mut h.segmentation;
    s.enabled = r.flag()?;
    if s.enabled {
        if primary_none {
            s.update_map = true;
            s.temporal_update = false;
            s.update_data = true;
        } else {
            s.update_map = r.flag()?;
            s.temporal_update = s.update_map && r.flag()?;
            s.update_data = r.flag()?;
        }
        if s.update_data {
            for i in 0..MAX_SEGMENTS {
                for j in 0..SEG_LVL_MAX {
                    let enabled = r.flag()?;
                    s.feature_enabled[i][j] = enabled;
                    let mut value = 0;
                    if enabled {
                        let bits = SEGMENTATION_FEATURE_BITS[j];
                        let limit = SEGMENTATION_FEATURE_MAX[j];
                        value = if SEGMENTATION_FEATURE_SIGNED[j] {
                            r.su(1 + bits)?.clamp(-limit, limit)
                        } else {
                            (r.f(bits)? as i32).clamp(0, limit)
                        };
                    }
                    s.feature_data[i][j] = value as i16;
                }
            }
        }
    } else {
        s.update_map = false;
        s.temporal_update = false;
        s.update_data = false;
        s.feature_enabled = [[false; SEG_LVL_MAX]; MAX_SEGMENTS];
        s.feature_data = [[0; SEG_LVL_MAX]; MAX_SEGMENTS];
    }
    s.seg_id_pre_skip = false;
    s.last_active_seg_id = 0;
    for i in 0..MAX_SEGMENTS {
        for j in 0..SEG_LVL_MAX {
            if s.feature_enabled[i][j] {
                s.last_active_seg_id = i as u8;
                if j >= SEG_LVL_REF_FRAME {
                    s.seg_id_pre_skip = true;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn delta_params(r: &mut BitReader<'_>, h: &mut FrameHeader) -> Result<(), Error> {
    let d = &mut h.delta;
    if h.quantization.base_q_idx > 0 {
        d.delta_q_present = r.flag()?;
    }
    if d.delta_q_present {
        d.delta_q_res = r.f(2)? as u8;
        if !h.allow_intrabc {
            d.delta_lf_present = r.flag()?;
        }
        if d.delta_lf_present {
            d.delta_lf_res = r.f(2)? as u8;
            d.delta_lf_multi = r.flag()?;
        }
    }
    Ok(())
}

pub(super) fn loop_filter_params(
    r: &mut BitReader<'_>,
    seq: &SequenceHeader,
    h: &mut FrameHeader,
) -> Result<(), Error> {
    let lf = &mut h.loop_filter;
    if h.coded_lossless || h.allow_intrabc {
        lf.level[0] = 0;
        lf.level[1] = 0;
        lf.ref_deltas = DEFAULT_LOOP_FILTER_REF_DELTAS;
        lf.mode_deltas = [0; 2];
        return Ok(());
    }
    lf.level[0] = r.f(6)? as u8;
    lf.level[1] = r.f(6)? as u8;
    if seq.color_config.num_planes() > 1 && (lf.level[0] != 0 || lf.level[1] != 0) {
        lf.level[2] = r.f(6)? as u8;
        lf.level[3] = r.f(6)? as u8;
    }
    lf.sharpness = r.f(3)? as u8;
    lf.delta_enabled = r.flag()?;
    if lf.delta_enabled {
        lf.delta_update = r.flag()?;
        if lf.delta_update {
            for i in 0..NUM_REF_FRAMES {
                if r.flag()? {
                    lf.update_ref_delta |= 1 << i;
                    lf.ref_deltas[i] = r.su(7)? as i8;
                }
            }
            for i in 0..2 {
                if r.flag()? {
                    lf.update_mode_delta |= 1 << i;
                    lf.mode_deltas[i] = r.su(7)? as i8;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn cdef_params(
    r: &mut BitReader<'_>,
    seq: &SequenceHeader,
    h: &mut FrameHeader,
) -> Result<(), Error> {
    let c = &mut h.cdef;
    if h.coded_lossless || h.allow_intrabc || !seq.enable_cdef {
        // cdef_bits, the first strengths and CdefDamping - 3 are zero.
        *c = Cdef::default();
        return Ok(());
    }
    c.damping_minus_3 = r.f(2)? as u8;
    c.bits = r.f(2)? as u8;
    for i in 0..(1 << c.bits) {
        c.y_pri_strength[i] = r.f(4)? as u8;
        c.y_sec_strength[i] = r.f(2)? as u8;
        if c.y_sec_strength[i] == 3 {
            c.y_sec_strength[i] += 1;
        }
        if seq.color_config.num_planes() > 1 {
            c.uv_pri_strength[i] = r.f(4)? as u8;
            c.uv_sec_strength[i] = r.f(2)? as u8;
            if c.uv_sec_strength[i] == 3 {
                c.uv_sec_strength[i] += 1;
            }
        }
    }
    Ok(())
}

pub(super) fn lr_params(
    r: &mut BitReader<'_>,
    seq: &SequenceHeader,
    h: &mut FrameHeader,
) -> Result<(), Error> {
    let lr = &mut h.loop_restoration;
    *lr = LoopRestoration::default();
    if h.all_lossless || h.allow_intrabc || !seq.enable_restoration {
        return Ok(());
    }
    let c = &seq.color_config;
    for i in 0..c.num_planes() {
        // Remap_Lr_Type
        lr.frame_restoration_type[i] = match r.f(2)? {
            0 => RestorationType::None,
            1 => RestorationType::Switchable,
            2 => RestorationType::Wiener,
            _ => RestorationType::Sgrproj,
        };
        if lr.frame_restoration_type[i] != RestorationType::None {
            lr.uses_lr = true;
            if i > 0 {
                lr.uses_chroma_lr = true;
            }
        }
    }
    if lr.uses_lr {
        let mut lr_unit_shift = r.f(1)?;
        if seq.use_128x128_superblock {
            lr_unit_shift += 1;
        } else if lr_unit_shift != 0 {
            lr_unit_shift += r.f(1)?;
        }
        let size0 = RESTORATION_TILESIZE_MAX >> (2 - lr_unit_shift);
        let lr_uv_shift = if c.subsampling_x && c.subsampling_y && lr.uses_chroma_lr {
            r.f(1)?
        } else {
            0
        };
        lr.loop_restoration_size = [size0, size0 >> lr_uv_shift, size0 >> lr_uv_shift];
    }
    Ok(())
}
