// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
use super::*;

/// skip_mode_params() of section 5.9.22.
pub(super) fn skip_mode_params(
    r: &mut BitReader<'_>,
    seq: &SequenceHeader,
    state: &RefState,
    h: &mut FrameHeader,
) -> Result<(), Error> {
    let mut allowed = false;
    if !h.frame_is_intra() && h.reference_select && seq.enable_order_hint {
        let dist = |a: u8, b: u8| seq.relative_dist(u32::from(a), u32::from(b));
        let hint_of = |i: usize| state.slots[usize::from(h.ref_frame_idx[i])].order_hint;
        let mut forward: Option<(usize, u8)> = None;
        let mut backward: Option<(usize, u8)> = None;
        for i in 0..REFS_PER_FRAME {
            let ref_hint = hint_of(i);
            if dist(ref_hint, h.order_hint) < 0 {
                if forward.is_none_or(|(_, f)| dist(ref_hint, f) > 0) {
                    forward = Some((i, ref_hint));
                }
            } else if dist(ref_hint, h.order_hint) > 0
                && backward.is_none_or(|(_, b)| dist(ref_hint, b) < 0)
            {
                backward = Some((i, ref_hint));
            }
        }
        let pair = match (forward, backward) {
            (None, _) => None,
            (Some((f, _)), Some((b, _))) => Some((f, b)),
            (Some((f, forward_hint)), None) => {
                let mut second: Option<(usize, u8)> = None;
                for i in 0..REFS_PER_FRAME {
                    let ref_hint = hint_of(i);
                    if dist(ref_hint, forward_hint) < 0
                        && second.is_none_or(|(_, s)| dist(ref_hint, s) > 0)
                    {
                        second = Some((i, ref_hint));
                    }
                }
                second.map(|(s, _)| (f, s))
            }
        };
        if let Some((a, b)) = pair {
            allowed = true;
            h.skip_mode_frame = [(LAST_FRAME + a.min(b)) as u8, (LAST_FRAME + a.max(b)) as u8];
        }
    }
    h.skip_mode_present = allowed && r.flag()?;
    Ok(())
}

/// global_motion_params() of section 5.9.24.
pub(super) fn global_motion_params(
    r: &mut BitReader<'_>,
    h: &mut FrameHeader,
    prev: &[[i32; 6]; NUM_REF_FRAMES],
) -> Result<(), Error> {
    h.global_motion = GlobalMotion::default();
    if h.frame_is_intra() {
        return Ok(());
    }
    for ref_frame in LAST_FRAME..=ALTREF_FRAME {
        let model = if r.flag()? {
            if r.flag()? {
                WarpModel::RotZoom
            } else if r.flag()? {
                WarpModel::Translation
            } else {
                WarpModel::Affine
            }
        } else {
            WarpModel::Identity
        };
        h.global_motion.gm_type[ref_frame] = model;
        let hp = h.allow_high_precision_mv;
        let mut read = |idx: usize, gm: &mut [[i32; 6]; NUM_REF_FRAMES]| -> Result<(), Error> {
            let (abs_bits, prec_bits) = if idx < 2 {
                if model == WarpModel::Translation {
                    (
                        GM_ABS_TRANS_ONLY_BITS - u32::from(!hp),
                        GM_TRANS_ONLY_PREC_BITS - u32::from(!hp),
                    )
                } else {
                    (GM_ABS_TRANS_BITS, GM_TRANS_PREC_BITS)
                }
            } else {
                (GM_ABS_ALPHA_BITS, GM_ALPHA_PREC_BITS)
            };
            let prec_diff = WARPEDMODEL_PREC_BITS - prec_bits;
            let round = if idx % 3 == 2 {
                1i32 << WARPEDMODEL_PREC_BITS
            } else {
                0
            };
            let sub = if idx % 3 == 2 { 1i32 << prec_bits } else { 0 };
            let mx = 1i32 << abs_bits;
            let reference = (prev[ref_frame][idx] >> prec_diff) - sub;
            let value = r.signed_subexp_with_ref(-mx, mx + 1, reference)?;
            gm[ref_frame][idx] = (value << prec_diff) + round;
            Ok(())
        };
        let gm = &mut h.global_motion.gm_params;
        if model >= WarpModel::RotZoom {
            read(2, gm)?;
            read(3, gm)?;
            if model == WarpModel::Affine {
                read(4, gm)?;
                read(5, gm)?;
            } else {
                gm[ref_frame][4] = -gm[ref_frame][3];
                gm[ref_frame][5] = gm[ref_frame][2];
            }
        }
        if model >= WarpModel::Translation {
            read(0, gm)?;
            read(1, gm)?;
        }
    }
    Ok(())
}

impl PartialOrd for WarpModel {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some((*self as u8).cmp(&(*other as u8)))
    }
}
