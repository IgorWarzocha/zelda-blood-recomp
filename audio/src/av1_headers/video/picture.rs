// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
use super::*;
impl PictureInfo {
    pub fn new(h: &FrameHeader) -> Self {
        let t = &h.tile_info;
        let q = &h.quantization;
        let s = &h.segmentation;
        let lf = &h.loop_filter;
        let c = &h.cdef;
        let lr = &h.loop_restoration;
        let gm = &h.global_motion;
        let mut expected_frame_id = [0; 8];
        expected_frame_id[1..].copy_from_slice(&h.expected_frame_id);
        let n_cols = t.tile_cols as usize;
        let n_rows = t.tile_rows as usize;
        Self {
            error_resilient_mode: h.error_resilient_mode,
            disable_cdf_update: h.disable_cdf_update,
            use_superres: h.size.use_superres,
            render_and_frame_size_different: h.size.render_and_frame_size_different,
            allow_screen_content_tools: h.allow_screen_content_tools,
            is_filter_switchable: h.is_filter_switchable,
            force_integer_mv: h.force_integer_mv,
            frame_size_override_flag: h.frame_size_override_flag,
            buffer_removal_time_present_flag: h.buffer_removal_time_present_flag,
            allow_intrabc: h.allow_intrabc,
            frame_refs_short_signaling: h.frame_refs_short_signaling,
            allow_high_precision_mv: h.allow_high_precision_mv,
            is_motion_mode_switchable: h.is_motion_mode_switchable,
            use_ref_frame_mvs: h.use_ref_frame_mvs,
            disable_frame_end_update_cdf: h.disable_frame_end_update_cdf,
            allow_warped_motion: h.allow_warped_motion,
            reduced_tx_set: h.reduced_tx_set,
            reference_select: h.reference_select,
            skip_mode_present: h.skip_mode_present,
            delta_q_present: h.delta.delta_q_present,
            delta_lf_present: h.delta.delta_lf_present,
            delta_lf_multi: h.delta.delta_lf_multi,
            segmentation_enabled: s.enabled,
            segmentation_update_map: s.update_map,
            segmentation_temporal_update: s.temporal_update,
            segmentation_update_data: s.update_data,
            uses_lr: lr.uses_lr,
            uses_chroma_lr: lr.uses_chroma_lr,
            apply_grain: h.film_grain.apply_grain,
            frame_type: h.frame_type as u8,
            current_frame_id: h.current_frame_id,
            order_hint: h.order_hint,
            primary_ref_frame: h.primary_ref_frame,
            refresh_frame_flags: h.refresh_frame_flags,
            interpolation_filter: h.interpolation_filter as u8,
            tx_mode: h.tx_mode as u8,
            delta_q_res: h.delta.delta_q_res,
            delta_lf_res: h.delta.delta_lf_res,
            skip_mode_frame: if h.skip_mode_present {
                h.skip_mode_frame
            } else {
                [0; 2]
            },
            coded_denom: h.size.coded_denom,
            order_hints: h.order_hints,
            expected_frame_id,
            tile_info: TileInfo {
                uniform_tile_spacing_flag: t.uniform_tile_spacing_flag,
                tile_cols: t.tile_cols as u8,
                tile_rows: t.tile_rows as u8,
                context_update_tile_id: t.context_update_tile_id as u16,
                tile_size_bytes_minus_1: t.tile_size_bytes_minus_1,
                mi_col_starts: t.mi_col_starts[..n_cols]
                    .iter()
                    .map(|&v| v as u16)
                    .collect(),
                mi_row_starts: t.mi_row_starts[..n_rows]
                    .iter()
                    .map(|&v| v as u16)
                    .collect(),
                width_in_sbs_minus_1: t.width_in_sbs_minus_1.iter().map(|&v| v as u16).collect(),
                height_in_sbs_minus_1: t.height_in_sbs_minus_1.iter().map(|&v| v as u16).collect(),
            },
            quantization: Quantization {
                using_qmatrix: q.using_qmatrix,
                diff_uv_delta: q.diff_uv_delta,
                base_q_idx: q.base_q_idx,
                delta_q_y_dc: q.delta_q_y_dc,
                delta_q_u_dc: q.delta_q_u_dc,
                delta_q_u_ac: q.delta_q_u_ac,
                delta_q_v_dc: q.delta_q_v_dc,
                delta_q_v_ac: q.delta_q_v_ac,
                qm_y: q.qm_y,
                qm_u: q.qm_u,
                qm_v: q.qm_v,
            },
            segmentation: Segmentation {
                feature_enabled: std::array::from_fn(|i| {
                    s.feature_enabled[i]
                        .iter()
                        .enumerate()
                        .fold(0, |m, (j, &on)| m | (u8::from(on) << j))
                }),
                feature_data: s.feature_data,
            },
            loop_filter: LoopFilter {
                loop_filter_delta_enabled: lf.delta_enabled,
                loop_filter_delta_update: lf.delta_update,
                loop_filter_level: lf.level,
                loop_filter_sharpness: lf.sharpness,
                update_ref_delta: lf.update_ref_delta,
                loop_filter_ref_deltas: lf.ref_deltas,
                update_mode_delta: lf.update_mode_delta,
                loop_filter_mode_deltas: lf.mode_deltas,
            },
            cdef: Cdef {
                cdef_damping_minus_3: c.damping_minus_3,
                cdef_bits: c.bits,
                cdef_y_pri_strength: c.y_pri_strength,
                cdef_y_sec_strength: c.y_sec_strength.map(coded_sec_strength),
                cdef_uv_pri_strength: c.uv_pri_strength,
                cdef_uv_sec_strength: c.uv_sec_strength.map(coded_sec_strength),
            },
            loop_restoration: LoopRestoration {
                frame_restoration_type: lr.frame_restoration_type.map(|t| t as u8),
                log2_restoration_size_minus_5: lr
                    .loop_restoration_size
                    .map(|size| size.checked_ilog2().map_or(0, |log2| log2 as u16 - 5)),
            },
            global_motion: GlobalMotion {
                gm_type: gm.gm_type.map(|t| t as u8),
                gm_params: gm.gm_params,
            },
            film_grain: FilmGrain::new(&h.film_grain),
        }
    }
}

/// The coded cdef_*_sec_strength for the spec's value (4 was coded as 3).
fn coded_sec_strength(strength: u8) -> u8 {
    if strength == 4 { 3 } else { strength }
}
