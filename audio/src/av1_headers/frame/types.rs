// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
use super::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameType {
    Key = 0,
    Inter = 1,
    IntraOnly = 2,
    Switch = 3,
}

impl FrameType {
    pub(super) fn from_raw(v: u32) -> Self {
        match v & 3 {
            0 => Self::Key,
            1 => Self::Inter,
            2 => Self::IntraOnly,
            _ => Self::Switch,
        }
    }

    /// FrameIsIntra.
    pub fn is_intra(self) -> bool {
        matches!(self, Self::Key | Self::IntraOnly)
    }
}

/// interpolation_filter, with StdVideoAV1InterpolationFilter's values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum InterpolationFilter {
    #[default]
    EightTap = 0,
    EightTapSmooth = 1,
    EightTapSharp = 2,
    Bilinear = 3,
    Switchable = 4,
}

/// TxMode, with StdVideoAV1TxMode's values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum TxMode {
    #[default]
    Only4x4 = 0,
    Largest = 1,
    Select = 2,
}

/// FrameRestorationType, with StdVideoAV1FrameRestorationType's values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum RestorationType {
    #[default]
    None = 0,
    Wiener = 1,
    Sgrproj = 2,
    Switchable = 3,
}

/// GmType, with the spec's (and Vulkan's) values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum WarpModel {
    #[default]
    Identity = 0,
    Translation = 1,
    RotZoom = 2,
    Affine = 3,
}

/// frame_size(), superres_params(), render_size() and compute_image_size().
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameSize {
    /// FrameWidth: the coded width, after the superres downscale.
    pub frame_width: u32,
    pub frame_height: u32,
    /// UpscaledWidth.
    pub upscaled_width: u32,
    pub render_width: u32,
    pub render_height: u32,
    pub render_and_frame_size_different: bool,
    /// The size was copied from a reference (found_ref in
    /// frame_size_with_refs).
    pub found_ref: bool,
    pub use_superres: bool,
    /// coded_denom; SuperresDenom = coded_denom + 9 when use_superres.
    pub coded_denom: u8,
    pub superres_denom: u32,
    pub mi_cols: u32,
    pub mi_rows: u32,
}

/// tile_info().
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TileInfo {
    pub uniform_tile_spacing_flag: bool,
    pub tile_cols: u32,
    pub tile_rows: u32,
    pub tile_cols_log2: u32,
    pub tile_rows_log2: u32,
    /// MiColStarts, tile_cols + 1 entries (the last is MiCols).
    pub mi_col_starts: Vec<u32>,
    /// MiRowStarts, tile_rows + 1 entries (the last is MiRows).
    pub mi_row_starts: Vec<u32>,
    /// Tile widths and heights in superblocks, minus one.
    pub width_in_sbs_minus_1: Vec<u32>,
    pub height_in_sbs_minus_1: Vec<u32>,
    pub context_update_tile_id: u32,
    /// TileSizeBytes - 1; zero when there is a single tile.
    pub tile_size_bytes_minus_1: u8,
}

impl TileInfo {
    pub fn num_tiles(&self) -> u32 {
        self.tile_cols * self.tile_rows
    }
}

/// quantization_params().
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Quantization {
    pub base_q_idx: u8,
    pub delta_q_y_dc: i8,
    pub diff_uv_delta: bool,
    pub delta_q_u_dc: i8,
    pub delta_q_u_ac: i8,
    pub delta_q_v_dc: i8,
    pub delta_q_v_ac: i8,
    pub using_qmatrix: bool,
    pub qm_y: u8,
    pub qm_u: u8,
    pub qm_v: u8,
}

/// segmentation_params(), with the feature state loaded from the primary
/// reference when not updated.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Segmentation {
    pub enabled: bool,
    pub update_map: bool,
    pub temporal_update: bool,
    pub update_data: bool,
    pub feature_enabled: [[bool; SEG_LVL_MAX]; MAX_SEGMENTS],
    pub feature_data: [[i16; SEG_LVL_MAX]; MAX_SEGMENTS],
    pub seg_id_pre_skip: bool,
    pub last_active_seg_id: u8,
}

impl Segmentation {
    /// seg_feature_active_idx().
    pub fn feature_active(&self, segment: usize, feature: usize) -> bool {
        self.enabled && self.feature_enabled[segment][feature]
    }
}

/// delta_q_params() and delta_lf_params().
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeltaParams {
    pub delta_q_present: bool,
    /// delta_q_res (log2 of the resolution).
    pub delta_q_res: u8,
    pub delta_lf_present: bool,
    pub delta_lf_res: u8,
    pub delta_lf_multi: bool,
}

/// loop_filter_params().
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopFilter {
    /// loop_filter_level[0..4]: Y vertical, Y horizontal, U, V.
    pub level: [u8; 4],
    pub sharpness: u8,
    pub delta_enabled: bool,
    pub delta_update: bool,
    /// Bit i: update_ref_delta for reference i was set.
    pub update_ref_delta: u8,
    pub ref_deltas: [i8; NUM_REF_FRAMES],
    /// Bit i: update_mode_delta for mode i was set.
    pub update_mode_delta: u8,
    pub mode_deltas: [i8; 2],
}

impl Default for LoopFilter {
    fn default() -> Self {
        Self {
            level: [0; 4],
            sharpness: 0,
            delta_enabled: false,
            delta_update: false,
            update_ref_delta: 0,
            ref_deltas: DEFAULT_LOOP_FILTER_REF_DELTAS,
            update_mode_delta: 0,
            mode_deltas: [0; 2],
        }
    }
}

/// cdef_params(). Secondary strengths hold the spec's adjusted values
/// (a coded 3 reads as 4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cdef {
    pub damping_minus_3: u8,
    pub bits: u8,
    pub y_pri_strength: [u8; 8],
    pub y_sec_strength: [u8; 8],
    pub uv_pri_strength: [u8; 8],
    pub uv_sec_strength: [u8; 8],
}

/// lr_params().
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoopRestoration {
    pub frame_restoration_type: [RestorationType; 3],
    /// LoopRestorationSize in samples; zero for every plane when unused.
    pub loop_restoration_size: [u16; 3],
    pub uses_lr: bool,
    pub uses_chroma_lr: bool,
}

/// global_motion_params(), indexed by reference name (0 unused).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlobalMotion {
    pub gm_type: [WarpModel; NUM_REF_FRAMES],
    pub gm_params: [[i32; 6]; NUM_REF_FRAMES],
}

impl Default for GlobalMotion {
    fn default() -> Self {
        Self {
            gm_type: [WarpModel::Identity; NUM_REF_FRAMES],
            gm_params: default_gm_params(),
        }
    }
}

/// The identity warp for every reference.
pub fn default_gm_params() -> [[i32; 6]; NUM_REF_FRAMES] {
    let identity = [
        0,
        0,
        1 << WARPEDMODEL_PREC_BITS,
        0,
        0,
        1 << WARPEDMODEL_PREC_BITS,
    ];
    [identity; NUM_REF_FRAMES]
}

/// film_grain_params(). With update_grain clear, the parameters hold the
/// values loaded from film_grain_params_ref_idx (with this frame's
/// grain_seed), so they are always complete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilmGrainParams {
    pub apply_grain: bool,
    pub grain_seed: u16,
    pub update_grain: bool,
    pub film_grain_params_ref_idx: u8,
    pub num_y_points: u8,
    pub point_y_value: [u8; 14],
    pub point_y_scaling: [u8; 14],
    pub chroma_scaling_from_luma: bool,
    pub num_cb_points: u8,
    pub point_cb_value: [u8; 10],
    pub point_cb_scaling: [u8; 10],
    pub num_cr_points: u8,
    pub point_cr_value: [u8; 10],
    pub point_cr_scaling: [u8; 10],
    pub grain_scaling_minus_8: u8,
    pub ar_coeff_lag: u8,
    pub ar_coeffs_y_plus_128: [u8; 24],
    pub ar_coeffs_cb_plus_128: [u8; 25],
    pub ar_coeffs_cr_plus_128: [u8; 25],
    pub ar_coeff_shift_minus_6: u8,
    pub grain_scale_shift: u8,
    pub cb_mult: u8,
    pub cb_luma_mult: u8,
    pub cb_offset: u16,
    pub cr_mult: u8,
    pub cr_luma_mult: u8,
    pub cr_offset: u16,
    pub overlap_flag: bool,
    pub clip_to_restricted_range: bool,
}

impl Default for FilmGrainParams {
    /// reset_grain_params(): everything zero.
    fn default() -> Self {
        Self {
            apply_grain: false,
            grain_seed: 0,
            update_grain: false,
            film_grain_params_ref_idx: 0,
            num_y_points: 0,
            point_y_value: [0; 14],
            point_y_scaling: [0; 14],
            chroma_scaling_from_luma: false,
            num_cb_points: 0,
            point_cb_value: [0; 10],
            point_cb_scaling: [0; 10],
            num_cr_points: 0,
            point_cr_value: [0; 10],
            point_cr_scaling: [0; 10],
            grain_scaling_minus_8: 0,
            ar_coeff_lag: 0,
            ar_coeffs_y_plus_128: [0; 24],
            ar_coeffs_cb_plus_128: [0; 25],
            ar_coeffs_cr_plus_128: [0; 25],
            ar_coeff_shift_minus_6: 0,
            grain_scale_shift: 0,
            cb_mult: 0,
            cb_luma_mult: 0,
            cb_offset: 0,
            cr_mult: 0,
            cr_luma_mult: 0,
            cr_offset: 0,
            overlap_flag: false,
            clip_to_restricted_range: false,
        }
    }
}

/// A parsed uncompressed_header().
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub show_existing_frame: bool,
    pub frame_to_show_map_idx: u8,
    /// temporal_point_info(), when present.
    pub frame_presentation_time: Option<u32>,
    pub display_frame_id: u32,
    pub frame_type: FrameType,
    pub show_frame: bool,
    pub showable_frame: bool,
    pub error_resilient_mode: bool,
    pub disable_cdf_update: bool,
    pub allow_screen_content_tools: bool,
    pub force_integer_mv: bool,
    pub current_frame_id: u32,
    pub frame_size_override_flag: bool,
    /// OrderHint.
    pub order_hint: u8,
    pub primary_ref_frame: u8,
    pub buffer_removal_time_present_flag: bool,
    /// buffer_removal_time per operating point (zero where absent).
    pub buffer_removal_time: Vec<u32>,
    pub refresh_frame_flags: u8,
    /// ref_order_hint[], when coded (error resilient frames with order hints).
    pub ref_order_hint: Option<[u8; NUM_REF_FRAMES]>,
    pub allow_intrabc: bool,
    pub frame_refs_short_signaling: bool,
    pub last_frame_idx: u8,
    pub gold_frame_idx: u8,
    /// ref_frame_idx[]: the slot each of LAST..ALTREF uses. Meaningless on
    /// intra frames.
    pub ref_frame_idx: [u8; REFS_PER_FRAME],
    /// expectedFrameId[], when frame ids are present.
    pub expected_frame_id: [u32; REFS_PER_FRAME],
    pub size: FrameSize,
    pub allow_high_precision_mv: bool,
    pub is_filter_switchable: bool,
    pub interpolation_filter: InterpolationFilter,
    pub is_motion_mode_switchable: bool,
    pub use_ref_frame_mvs: bool,
    /// OrderHints[], indexed by reference name.
    pub order_hints: [u8; NUM_REF_FRAMES],
    /// RefFrameSignBias[] as a bit mask indexed by reference name.
    pub ref_frame_sign_bias: u8,
    pub disable_frame_end_update_cdf: bool,
    pub tile_info: TileInfo,
    pub quantization: Quantization,
    pub segmentation: Segmentation,
    pub delta: DeltaParams,
    pub coded_lossless: bool,
    pub all_lossless: bool,
    pub lossless_array: [bool; MAX_SEGMENTS],
    /// SegQMLevel[plane][segment], when using_qmatrix.
    pub seg_qm_level: [[u8; MAX_SEGMENTS]; 3],
    pub loop_filter: LoopFilter,
    pub cdef: Cdef,
    pub loop_restoration: LoopRestoration,
    pub tx_mode: TxMode,
    pub reference_select: bool,
    pub skip_mode_present: bool,
    /// SkipModeFrame[], reference names, when skip mode is allowed.
    pub skip_mode_frame: [u8; 2],
    pub allow_warped_motion: bool,
    pub reduced_tx_set: bool,
    pub global_motion: GlobalMotion,
    pub film_grain: FilmGrainParams,
    /// Bytes of the OBU payload the header took, up to (not including) the
    /// byte_alignment() that follows it in a frame OBU.
    pub header_bits: usize,
}
