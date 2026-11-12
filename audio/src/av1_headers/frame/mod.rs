// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
//! The uncompressed frame header of AV1 spec section 5.9, with the
//! semantics of section 6.8 and the processes of section 7 that header
//! parsing depends on (set_frame_refs, superres, segmentation lookups).

use crate::av1_headers::Error;
use crate::av1_headers::bits::BitReader;
use crate::av1_headers::refs::{DEFAULT_LOOP_FILTER_REF_DELTAS, RefState};
use crate::av1_headers::sequence::{
    SELECT_INTEGER_MV, SELECT_SCREEN_CONTENT_TOOLS, SequenceHeader,
};

pub const NUM_REF_FRAMES: usize = 8;
pub const REFS_PER_FRAME: usize = 7;
pub const PRIMARY_REF_NONE: u8 = 7;
pub const MAX_SEGMENTS: usize = 8;
pub const SEG_LVL_MAX: usize = 8;
pub const SEG_LVL_ALT_Q: usize = 0;
pub const SEG_LVL_REF_FRAME: usize = 5;
pub const MAX_TILE_COLS: u32 = 64;
pub const MAX_TILE_ROWS: u32 = 64;
const MAX_TILE_WIDTH: u32 = 4096;
const MAX_TILE_AREA: u32 = 4096 * 2304;
const SUPERRES_NUM: u32 = 8;
const SUPERRES_DENOM_MIN: u32 = 9;
const SUPERRES_DENOM_BITS: u32 = 3;
const WARPEDMODEL_PREC_BITS: u32 = 16;
const GM_ABS_TRANS_BITS: u32 = 12;
const GM_ABS_TRANS_ONLY_BITS: u32 = 9;
const GM_ABS_ALPHA_BITS: u32 = 12;
const GM_ALPHA_PREC_BITS: u32 = 15;
const GM_TRANS_PREC_BITS: u32 = 6;
const GM_TRANS_ONLY_PREC_BITS: u32 = 3;
const RESTORATION_TILESIZE_MAX: u16 = 256;

/// Reference names (section 6.10.24's ref_frame values).
pub const INTRA_FRAME: usize = 0;
pub const LAST_FRAME: usize = 1;
pub const LAST2_FRAME: usize = 2;
pub const LAST3_FRAME: usize = 3;
pub const GOLDEN_FRAME: usize = 4;
pub const BWDREF_FRAME: usize = 5;
pub const ALTREF2_FRAME: usize = 6;
pub const ALTREF_FRAME: usize = 7;

const SEGMENTATION_FEATURE_BITS: [u32; SEG_LVL_MAX] = [8, 6, 6, 6, 6, 3, 0, 0];
const SEGMENTATION_FEATURE_SIGNED: [bool; SEG_LVL_MAX] =
    [true, true, true, true, true, false, false, false];
const SEGMENTATION_FEATURE_MAX: [i32; SEG_LVL_MAX] = [255, 63, 63, 63, 63, 7, 0, 0];

/// frame_type, with StdVideoAV1FrameType's values.
mod types;
pub use types::*;
impl FrameHeader {
    /// FrameIsIntra.
    pub fn frame_is_intra(&self) -> bool {
        self.frame_type.is_intra()
    }

    /// get_qidx(1, segment): the segment's quantizer index without
    /// block-level deltas.
    pub fn qindex(&self, segment: usize) -> u8 {
        qidx(&self.quantization, &self.segmentation, segment)
    }

    fn empty(frame_type: FrameType) -> Self {
        Self {
            show_existing_frame: false,
            frame_to_show_map_idx: 0,
            frame_presentation_time: None,
            display_frame_id: 0,
            frame_type,
            show_frame: false,
            showable_frame: false,
            error_resilient_mode: false,
            disable_cdf_update: false,
            allow_screen_content_tools: false,
            force_integer_mv: false,
            current_frame_id: 0,
            frame_size_override_flag: false,
            order_hint: 0,
            primary_ref_frame: PRIMARY_REF_NONE,
            buffer_removal_time_present_flag: false,
            buffer_removal_time: Vec::new(),
            refresh_frame_flags: 0,
            ref_order_hint: None,
            allow_intrabc: false,
            frame_refs_short_signaling: false,
            last_frame_idx: 0,
            gold_frame_idx: 0,
            ref_frame_idx: [0; REFS_PER_FRAME],
            expected_frame_id: [0; REFS_PER_FRAME],
            size: FrameSize::default(),
            allow_high_precision_mv: false,
            is_filter_switchable: false,
            interpolation_filter: InterpolationFilter::EightTap,
            is_motion_mode_switchable: false,
            use_ref_frame_mvs: false,
            order_hints: [0; NUM_REF_FRAMES],
            ref_frame_sign_bias: 0,
            disable_frame_end_update_cdf: true,
            tile_info: TileInfo::default(),
            quantization: Quantization::default(),
            segmentation: Segmentation::default(),
            delta: DeltaParams::default(),
            coded_lossless: false,
            all_lossless: false,
            lossless_array: [false; MAX_SEGMENTS],
            seg_qm_level: [[0; MAX_SEGMENTS]; 3],
            loop_filter: LoopFilter::default(),
            cdef: Cdef::default(),
            loop_restoration: LoopRestoration::default(),
            tx_mode: TxMode::Only4x4,
            reference_select: false,
            skip_mode_present: false,
            skip_mode_frame: [0; 2],
            allow_warped_motion: false,
            reduced_tx_set: false,
            global_motion: GlobalMotion::default(),
            film_grain: FilmGrainParams::default(),
            header_bits: 0,
        }
    }

    /// Parses uncompressed_header() from `r`, reading and updating `state`
    /// as the spec does while parsing (RefValid and RefOrderHint resets,
    /// OrderHints, current_frame_id). The reference frame update process
    /// is left to the caller, which runs it once the frame is complete.
    pub fn parse(
        r: &mut BitReader<'_>,
        seq: &SequenceHeader,
        state: &mut RefState,
        temporal_id: u8,
        spatial_id: u8,
    ) -> Result<Self, Error> {
        let start = r.position();
        let mut h = parse_uncompressed_header(r, seq, state, temporal_id, spatial_id)?;
        h.header_bits = r.position() - start;
        Ok(h)
    }
}

fn qidx(q: &Quantization, seg: &Segmentation, segment: usize) -> u8 {
    if seg.feature_active(segment, SEG_LVL_ALT_Q) {
        let data = i32::from(seg.feature_data[segment][SEG_LVL_ALT_Q]);
        (i32::from(q.base_q_idx) + data).clamp(0, 255) as u8
    } else {
        q.base_q_idx
    }
}

mod header;
use header::*;

mod references;
use references::*;

mod geometry;
use geometry::*;

mod filters;
use filters::*;

mod prediction;
use prediction::*;

mod grain;
use grain::*;
