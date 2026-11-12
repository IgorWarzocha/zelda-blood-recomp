// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
use super::*;
pub(super) fn parse_uncompressed_header(
    r: &mut BitReader<'_>,
    seq: &SequenceHeader,
    state: &mut RefState,
    temporal_id: u8,
    spatial_id: u8,
) -> Result<FrameHeader, Error> {
    let id_len = seq.frame_id_length();
    let all_frames = 0xffu8;
    let equal_picture_interval = seq
        .timing_info
        .as_ref()
        .is_some_and(|t| t.equal_picture_interval);
    let temporal_point_info = |r: &mut BitReader<'_>| -> Result<Option<u32>, Error> {
        match &seq.decoder_model_info {
            Some(m) if !equal_picture_interval => Ok(Some(
                r.f(u32::from(m.frame_presentation_time_length_minus_1) + 1)?,
            )),
            _ => Ok(None),
        }
    };

    let mut h;
    if seq.reduced_still_picture_header {
        h = FrameHeader::empty(FrameType::Key);
        h.show_frame = true;
    } else {
        if r.flag()? {
            // show_existing_frame
            let idx = r.f(3)? as u8;
            let slot = &state.slots[usize::from(idx)];
            if !slot.valid {
                return Err(Error::MissingReference(idx));
            }
            h = FrameHeader::empty(slot.frame_type);
            h.show_existing_frame = true;
            h.frame_to_show_map_idx = idx;
            h.frame_presentation_time = temporal_point_info(r)?;
            if seq.frame_id_numbers_present_flag {
                h.display_frame_id = r.f(id_len)?;
            }
            h.show_frame = true;
            h.current_frame_id = slot.frame_id;
            h.order_hint = slot.order_hint;
            h.order_hints = slot.saved_order_hints;
            h.size = FrameSize {
                frame_width: slot.frame_width,
                frame_height: slot.frame_height,
                upscaled_width: slot.upscaled_width,
                render_width: slot.render_width,
                render_height: slot.render_height,
                mi_cols: slot.mi_cols,
                mi_rows: slot.mi_rows,
                superres_denom: SUPERRES_NUM,
                ..FrameSize::default()
            };
            if h.frame_type == FrameType::Key {
                h.refresh_frame_flags = all_frames;
            }
            if seq.film_grain_params_present {
                h.film_grain = slot.film_grain.clone();
            }
            return Ok(h);
        }
        h = FrameHeader::empty(FrameType::from_raw(r.f(2)?));
        h.show_frame = r.flag()?;
        if h.show_frame {
            h.frame_presentation_time = temporal_point_info(r)?;
        }
        h.showable_frame = if h.show_frame {
            h.frame_type != FrameType::Key
        } else {
            r.flag()?
        };
        h.error_resilient_mode = if h.frame_type == FrameType::Switch
            || (h.frame_type == FrameType::Key && h.show_frame)
        {
            true
        } else {
            r.flag()?
        };
    }
    let frame_is_intra = h.frame_is_intra();

    if h.frame_type == FrameType::Key && h.show_frame {
        for slot in &mut state.slots {
            slot.valid = false;
            slot.order_hint = 0;
        }
        for hint in &mut state.order_hints[LAST_FRAME..] {
            *hint = 0;
        }
    }
    h.disable_cdf_update = r.flag()?;
    h.allow_screen_content_tools =
        if seq.seq_force_screen_content_tools == SELECT_SCREEN_CONTENT_TOOLS {
            r.flag()?
        } else {
            seq.seq_force_screen_content_tools != 0
        };
    h.force_integer_mv = if h.allow_screen_content_tools {
        if seq.seq_force_integer_mv == SELECT_INTEGER_MV {
            r.flag()?
        } else {
            seq.seq_force_integer_mv != 0
        }
    } else {
        false
    };
    if frame_is_intra {
        h.force_integer_mv = true;
    }
    if seq.frame_id_numbers_present_flag {
        h.current_frame_id = r.f(id_len)?;
        mark_ref_frames(seq, state, h.current_frame_id);
    }
    state.current_frame_id = h.current_frame_id;
    h.frame_size_override_flag = if h.frame_type == FrameType::Switch {
        true
    } else if seq.reduced_still_picture_header {
        false
    } else {
        r.flag()?
    };
    h.order_hint = r.f(u32::from(seq.order_hint_bits))? as u8;
    h.primary_ref_frame = if frame_is_intra || h.error_resilient_mode {
        PRIMARY_REF_NONE
    } else {
        r.f(3)? as u8
    };
    if let Some(model) = &seq.decoder_model_info {
        h.buffer_removal_time_present_flag = r.flag()?;
        if h.buffer_removal_time_present_flag {
            h.buffer_removal_time = vec![0; seq.operating_points.len()];
            for (op_num, op) in seq.operating_points.iter().enumerate() {
                if op.decoder_model_present {
                    let in_temporal = (op.idc >> temporal_id) & 1 != 0;
                    let in_spatial = (op.idc >> (spatial_id + 8)) & 1 != 0;
                    if op.idc == 0 || (in_temporal && in_spatial) {
                        let n = u32::from(model.buffer_removal_time_length_minus_1) + 1;
                        h.buffer_removal_time[op_num] = r.f(n)?;
                    }
                }
            }
        }
    }
    h.refresh_frame_flags =
        if h.frame_type == FrameType::Switch || (h.frame_type == FrameType::Key && h.show_frame) {
            all_frames
        } else {
            r.f(8)? as u8
        };
    if (!frame_is_intra || h.refresh_frame_flags != all_frames)
        && h.error_resilient_mode
        && seq.enable_order_hint
    {
        let mut hints = [0u8; NUM_REF_FRAMES];
        for (i, hint) in hints.iter_mut().enumerate() {
            *hint = r.f(u32::from(seq.order_hint_bits))? as u8;
            let slot = &mut state.slots[i];
            if *hint != slot.order_hint || !slot.valid {
                // The slot no longer holds the frame the encoder means;
                // the decoder substitutes a frame with this order hint.
                slot.valid = false;
                slot.order_hint = *hint;
            }
        }
        h.ref_order_hint = Some(hints);
    }

    if frame_is_intra {
        frame_size(r, seq, &mut h)?;
        render_size(r, &mut h)?;
        if h.allow_screen_content_tools && h.size.upscaled_width == h.size.frame_width {
            h.allow_intrabc = r.flag()?;
        }
    } else {
        if seq.enable_order_hint {
            h.frame_refs_short_signaling = r.flag()?;
            if h.frame_refs_short_signaling {
                h.last_frame_idx = r.f(3)? as u8;
                h.gold_frame_idx = r.f(3)? as u8;
                h.ref_frame_idx = set_frame_refs(seq, state, &h)?;
            }
        }
        for i in 0..REFS_PER_FRAME {
            if !h.frame_refs_short_signaling {
                h.ref_frame_idx[i] = r.f(3)? as u8;
            }
            if seq.frame_id_numbers_present_flag {
                let n = u32::from(seq.delta_frame_id_length_minus_2) + 2;
                let delta_frame_id = r.f(n)? + 1;
                h.expected_frame_id[i] =
                    (h.current_frame_id + (1 << id_len) - delta_frame_id) % (1 << id_len);
            }
        }
        for &idx in &h.ref_frame_idx {
            if !state.slots[usize::from(idx)].valid {
                return Err(Error::MissingReference(idx));
            }
        }
        if h.frame_size_override_flag && !h.error_resilient_mode {
            frame_size_with_refs(r, seq, state, &mut h)?;
        } else {
            frame_size(r, seq, &mut h)?;
            render_size(r, &mut h)?;
        }
        h.allow_high_precision_mv = if h.force_integer_mv { false } else { r.flag()? };
        h.is_filter_switchable = r.flag()?;
        h.interpolation_filter = if h.is_filter_switchable {
            InterpolationFilter::Switchable
        } else {
            match r.f(2)? {
                0 => InterpolationFilter::EightTap,
                1 => InterpolationFilter::EightTapSmooth,
                2 => InterpolationFilter::EightTapSharp,
                _ => InterpolationFilter::Bilinear,
            }
        };
        h.is_motion_mode_switchable = r.flag()?;
        h.use_ref_frame_mvs = if h.error_resilient_mode || !seq.enable_ref_frame_mvs {
            false
        } else {
            r.flag()?
        };
        for i in 0..REFS_PER_FRAME {
            let ref_frame = LAST_FRAME + i;
            let hint = state.slots[usize::from(h.ref_frame_idx[i])].order_hint;
            state.order_hints[ref_frame] = hint;
            let backward = seq.enable_order_hint
                && seq.relative_dist(u32::from(hint), u32::from(h.order_hint)) > 0;
            if backward {
                state.ref_frame_sign_bias |= 1 << ref_frame;
            } else {
                state.ref_frame_sign_bias &= !(1 << ref_frame);
            }
        }
    }
    h.order_hints = state.order_hints;
    h.ref_frame_sign_bias = state.ref_frame_sign_bias;

    h.disable_frame_end_update_cdf = if seq.reduced_still_picture_header || h.disable_cdf_update {
        true
    } else {
        r.flag()?
    };

    // load_previous() or setup_past_independence(): the state the
    // segmentation, loop filter and global motion syntax builds on.
    let mut prev_gm_params = default_gm_params();
    if h.primary_ref_frame == PRIMARY_REF_NONE {
        h.loop_filter.ref_deltas = DEFAULT_LOOP_FILTER_REF_DELTAS;
        h.loop_filter.mode_deltas = [0; 2];
    } else {
        let prev = &state.slots[usize::from(h.ref_frame_idx[usize::from(h.primary_ref_frame)])];
        prev_gm_params = prev.gm_params;
        h.loop_filter.ref_deltas = prev.loop_filter_ref_deltas;
        h.loop_filter.mode_deltas = prev.loop_filter_mode_deltas;
        h.segmentation.feature_enabled = prev.feature_enabled;
        h.segmentation.feature_data = prev.feature_data;
    }

    tile_info(r, seq, &mut h)?;
    quantization_params(r, seq, &mut h)?;
    segmentation_params(r, &mut h)?;
    delta_params(r, &mut h)?;

    h.coded_lossless = true;
    for segment in 0..MAX_SEGMENTS {
        let q = &h.quantization;
        let lossless = qidx(q, &h.segmentation, segment) == 0
            && q.delta_q_y_dc == 0
            && q.delta_q_u_ac == 0
            && q.delta_q_u_dc == 0
            && q.delta_q_v_ac == 0
            && q.delta_q_v_dc == 0;
        h.lossless_array[segment] = lossless;
        if !lossless {
            h.coded_lossless = false;
        }
        if q.using_qmatrix {
            let levels = if lossless {
                [15; 3]
            } else {
                [q.qm_y, q.qm_u, q.qm_v]
            };
            for (plane, level) in levels.into_iter().enumerate() {
                h.seg_qm_level[plane][segment] = level;
            }
        }
    }
    h.all_lossless = h.coded_lossless && h.size.frame_width == h.size.upscaled_width;

    loop_filter_params(r, seq, &mut h)?;
    cdef_params(r, seq, &mut h)?;
    lr_params(r, seq, &mut h)?;
    h.tx_mode = if h.coded_lossless {
        TxMode::Only4x4
    } else if r.flag()? {
        TxMode::Select
    } else {
        TxMode::Largest
    };
    h.reference_select = if frame_is_intra { false } else { r.flag()? };
    skip_mode_params(r, seq, state, &mut h)?;
    h.allow_warped_motion = if frame_is_intra || h.error_resilient_mode || !seq.enable_warped_motion
    {
        false
    } else {
        r.flag()?
    };
    h.reduced_tx_set = r.flag()?;
    global_motion_params(r, &mut h, &prev_gm_params)?;
    film_grain_params(r, seq, state, &mut h)?;
    Ok(h)
}
