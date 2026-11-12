// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
use super::*;

/// mark_ref_frames(idLen) of section 5.9.4.
pub(super) fn mark_ref_frames(seq: &SequenceHeader, state: &mut RefState, current_frame_id: u32) {
    let id_len = seq.frame_id_length();
    let diff_len = u32::from(seq.delta_frame_id_length_minus_2) + 2;
    for slot in &mut state.slots {
        let id = slot.frame_id;
        if current_frame_id > (1 << diff_len) {
            if id > current_frame_id || id < current_frame_id - (1 << diff_len) {
                slot.valid = false;
            }
        } else if id > current_frame_id && id < (1 << id_len) + current_frame_id - (1 << diff_len) {
            slot.valid = false;
        }
    }
}

/// set_frame_refs() of section 7.8: the reference selection behind
/// frame_refs_short_signaling.
pub(super) fn set_frame_refs(
    seq: &SequenceHeader,
    state: &RefState,
    h: &FrameHeader,
) -> Result<[u8; REFS_PER_FRAME], Error> {
    let mut ref_frame_idx = [-1i32; REFS_PER_FRAME];
    ref_frame_idx[0] = i32::from(h.last_frame_idx);
    ref_frame_idx[GOLDEN_FRAME - LAST_FRAME] = i32::from(h.gold_frame_idx);
    let mut used = [false; NUM_REF_FRAMES];
    used[usize::from(h.last_frame_idx)] = true;
    used[usize::from(h.gold_frame_idx)] = true;
    let cur_frame_hint = 1i32 << (seq.order_hint_bits - 1);
    let shifted: [i32; NUM_REF_FRAMES] = std::array::from_fn(|i| {
        cur_frame_hint
            + seq.relative_dist(
                u32::from(state.slots[i].order_hint),
                u32::from(h.order_hint),
            )
    });
    if shifted[usize::from(h.last_frame_idx)] >= cur_frame_hint
        || shifted[usize::from(h.gold_frame_idx)] >= cur_frame_hint
    {
        return Err(Error::Invalid(
            "short signaling LAST or GOLDEN is not a forward reference",
        ));
    }

    // find_latest_backward, find_earliest_backward, find_latest_forward.
    let find = |used: &[bool; NUM_REF_FRAMES], backward: bool, latest: bool| -> Option<usize> {
        let mut best: Option<(usize, i32)> = None;
        for (i, &hint) in shifted.iter().enumerate() {
            let side = if backward {
                hint >= cur_frame_hint
            } else {
                hint < cur_frame_hint
            };
            if used[i] || !side {
                continue;
            }
            let better = match best {
                None => true,
                Some((_, b)) => {
                    if latest {
                        hint >= b
                    } else {
                        hint < b
                    }
                }
            };
            if better {
                best = Some((i, hint));
            }
        }
        best.map(|(i, _)| i)
    };

    if let Some(i) = find(&used, true, true) {
        ref_frame_idx[ALTREF_FRAME - LAST_FRAME] = i as i32;
        used[i] = true;
    }
    if let Some(i) = find(&used, true, false) {
        ref_frame_idx[BWDREF_FRAME - LAST_FRAME] = i as i32;
        used[i] = true;
    }
    if let Some(i) = find(&used, true, false) {
        ref_frame_idx[ALTREF2_FRAME - LAST_FRAME] = i as i32;
        used[i] = true;
    }
    for ref_frame in [
        LAST2_FRAME,
        LAST3_FRAME,
        BWDREF_FRAME,
        ALTREF2_FRAME,
        ALTREF_FRAME,
    ] {
        if ref_frame_idx[ref_frame - LAST_FRAME] < 0
            && let Some(i) = find(&used, false, true)
        {
            ref_frame_idx[ref_frame - LAST_FRAME] = i as i32;
            used[i] = true;
        }
    }
    // Anything left gets the reference with the earliest order hint.
    let mut earliest: Option<(usize, i32)> = None;
    for (i, &hint) in shifted.iter().enumerate() {
        if earliest.is_none_or(|(_, e)| hint < e) {
            earliest = Some((i, hint));
        }
    }
    let earliest = earliest.map_or(0, |(i, _)| i as i32);
    Ok(ref_frame_idx.map(|i| if i < 0 { earliest } else { i } as u8))
}
