// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
//! sequence_header_obu() of AV1 spec section 5.5.

use crate::av1_headers::Error;
use crate::av1_headers::bits::BitReader;

/// seq_force_screen_content_tools / seq_force_integer_mv value meaning
/// "chosen per frame".
pub const SELECT_SCREEN_CONTENT_TOOLS: u8 = 2;
pub const SELECT_INTEGER_MV: u8 = 2;

/// timing_info().
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TimingInfo {
    pub num_units_in_display_tick: u32,
    pub time_scale: u32,
    pub equal_picture_interval: bool,
    pub num_ticks_per_picture_minus_1: u32,
}

/// decoder_model_info().
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DecoderModelInfo {
    pub buffer_delay_length_minus_1: u8,
    pub num_units_in_decoding_tick: u32,
    pub buffer_removal_time_length_minus_1: u8,
    pub frame_presentation_time_length_minus_1: u8,
}

/// One operating point of the sequence header.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OperatingPoint {
    pub idc: u16,
    pub seq_level_idx: u8,
    pub seq_tier: u8,
    pub decoder_model_present: bool,
    /// operating_parameters_info(), when decoder_model_present.
    pub decoder_buffer_delay: u32,
    pub encoder_buffer_delay: u32,
    pub low_delay_mode_flag: bool,
    pub initial_display_delay_present: bool,
    pub initial_display_delay_minus_1: u8,
}

/// color_config().
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorConfig {
    pub bit_depth: u8,
    pub mono_chrome: bool,
    pub color_description_present_flag: bool,
    pub color_primaries: u8,
    pub transfer_characteristics: u8,
    pub matrix_coefficients: u8,
    pub color_range: bool,
    pub subsampling_x: bool,
    pub subsampling_y: bool,
    pub chroma_sample_position: u8,
    pub separate_uv_delta_q: bool,
}

impl ColorConfig {
    /// NumPlanes.
    pub fn num_planes(&self) -> usize {
        if self.mono_chrome { 1 } else { 3 }
    }
}

/// A parsed sequence header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SequenceHeader {
    pub seq_profile: u8,
    pub still_picture: bool,
    pub reduced_still_picture_header: bool,
    pub timing_info: Option<TimingInfo>,
    pub decoder_model_info: Option<DecoderModelInfo>,
    pub initial_display_delay_present_flag: bool,
    pub operating_points: Vec<OperatingPoint>,
    pub frame_width_bits_minus_1: u8,
    pub frame_height_bits_minus_1: u8,
    pub max_frame_width_minus_1: u16,
    pub max_frame_height_minus_1: u16,
    pub frame_id_numbers_present_flag: bool,
    pub delta_frame_id_length_minus_2: u8,
    pub additional_frame_id_length_minus_1: u8,
    pub use_128x128_superblock: bool,
    pub enable_filter_intra: bool,
    pub enable_intra_edge_filter: bool,
    pub enable_interintra_compound: bool,
    pub enable_masked_compound: bool,
    pub enable_warped_motion: bool,
    pub enable_dual_filter: bool,
    pub enable_order_hint: bool,
    pub enable_jnt_comp: bool,
    pub enable_ref_frame_mvs: bool,
    /// 0, 1 or SELECT_SCREEN_CONTENT_TOOLS.
    pub seq_force_screen_content_tools: u8,
    /// 0, 1 or SELECT_INTEGER_MV.
    pub seq_force_integer_mv: u8,
    /// order_hint_bits_minus_1 + 1, or 0 without order hints.
    pub order_hint_bits: u8,
    pub enable_superres: bool,
    pub enable_cdef: bool,
    pub enable_restoration: bool,
    pub color_config: ColorConfig,
    pub film_grain_params_present: bool,
}

impl SequenceHeader {
    /// Parses the payload of a sequence header OBU.
    pub fn parse(payload: &[u8]) -> Result<Self, Error> {
        let mut r = BitReader::new(payload);
        Self::read(&mut r)
    }

    pub(crate) fn read(r: &mut BitReader<'_>) -> Result<Self, Error> {
        let seq_profile = r.f(3)? as u8;
        if seq_profile > 2 {
            return Err(Error::Unsupported("seq_profile above 2"));
        }
        let still_picture = r.flag()?;
        let reduced_still_picture_header = r.flag()?;
        let mut timing_info = None;
        let mut decoder_model_info = None;
        let mut initial_display_delay_present_flag = false;
        let mut operating_points = Vec::new();
        if reduced_still_picture_header {
            operating_points.push(OperatingPoint {
                seq_level_idx: r.f(5)? as u8,
                ..Default::default()
            });
        } else {
            if r.flag()? {
                let mut t = TimingInfo {
                    num_units_in_display_tick: r.f(32)?,
                    time_scale: r.f(32)?,
                    equal_picture_interval: r.flag()?,
                    num_ticks_per_picture_minus_1: 0,
                };
                if t.equal_picture_interval {
                    t.num_ticks_per_picture_minus_1 = r.uvlc()?;
                }
                timing_info = Some(t);
                if r.flag()? {
                    decoder_model_info = Some(DecoderModelInfo {
                        buffer_delay_length_minus_1: r.f(5)? as u8,
                        num_units_in_decoding_tick: r.f(32)?,
                        buffer_removal_time_length_minus_1: r.f(5)? as u8,
                        frame_presentation_time_length_minus_1: r.f(5)? as u8,
                    });
                }
            }
            initial_display_delay_present_flag = r.flag()?;
            let count = r.f(5)? + 1;
            for _ in 0..count {
                let mut op = OperatingPoint {
                    idc: r.f(12)? as u16,
                    seq_level_idx: r.f(5)? as u8,
                    ..Default::default()
                };
                if op.seq_level_idx > 7 {
                    op.seq_tier = r.f(1)? as u8;
                }
                if let Some(model) = &decoder_model_info {
                    op.decoder_model_present = r.flag()?;
                    if op.decoder_model_present {
                        let n = u32::from(model.buffer_delay_length_minus_1) + 1;
                        op.decoder_buffer_delay = r.f(n)?;
                        op.encoder_buffer_delay = r.f(n)?;
                        op.low_delay_mode_flag = r.flag()?;
                    }
                }
                if initial_display_delay_present_flag {
                    op.initial_display_delay_present = r.flag()?;
                    if op.initial_display_delay_present {
                        op.initial_display_delay_minus_1 = r.f(4)? as u8;
                    }
                }
                operating_points.push(op);
            }
        }
        let frame_width_bits_minus_1 = r.f(4)? as u8;
        let frame_height_bits_minus_1 = r.f(4)? as u8;
        let max_frame_width_minus_1 = r.f(u32::from(frame_width_bits_minus_1) + 1)? as u16;
        let max_frame_height_minus_1 = r.f(u32::from(frame_height_bits_minus_1) + 1)? as u16;
        let frame_id_numbers_present_flag = !reduced_still_picture_header && r.flag()?;
        let (mut delta_frame_id_length_minus_2, mut additional_frame_id_length_minus_1) = (0, 0);
        if frame_id_numbers_present_flag {
            delta_frame_id_length_minus_2 = r.f(4)? as u8;
            additional_frame_id_length_minus_1 = r.f(3)? as u8;
        }
        let use_128x128_superblock = r.flag()?;
        let enable_filter_intra = r.flag()?;
        let enable_intra_edge_filter = r.flag()?;
        let mut enable_interintra_compound = false;
        let mut enable_masked_compound = false;
        let mut enable_warped_motion = false;
        let mut enable_dual_filter = false;
        let mut enable_order_hint = false;
        let mut enable_jnt_comp = false;
        let mut enable_ref_frame_mvs = false;
        let mut seq_force_screen_content_tools = SELECT_SCREEN_CONTENT_TOOLS;
        let mut seq_force_integer_mv = SELECT_INTEGER_MV;
        let mut order_hint_bits = 0;
        if !reduced_still_picture_header {
            enable_interintra_compound = r.flag()?;
            enable_masked_compound = r.flag()?;
            enable_warped_motion = r.flag()?;
            enable_dual_filter = r.flag()?;
            enable_order_hint = r.flag()?;
            if enable_order_hint {
                enable_jnt_comp = r.flag()?;
                enable_ref_frame_mvs = r.flag()?;
            }
            let seq_choose_screen_content_tools = r.flag()?;
            if !seq_choose_screen_content_tools {
                seq_force_screen_content_tools = r.f(1)? as u8;
            }
            if seq_force_screen_content_tools > 0 {
                let seq_choose_integer_mv = r.flag()?;
                if !seq_choose_integer_mv {
                    seq_force_integer_mv = r.f(1)? as u8;
                }
            }
            if enable_order_hint {
                order_hint_bits = r.f(3)? as u8 + 1;
            }
        }
        let enable_superres = r.flag()?;
        let enable_cdef = r.flag()?;
        let enable_restoration = r.flag()?;
        let color_config = read_color_config(r, seq_profile)?;
        let film_grain_params_present = r.flag()?;
        Ok(Self {
            seq_profile,
            still_picture,
            reduced_still_picture_header,
            timing_info,
            decoder_model_info,
            initial_display_delay_present_flag,
            operating_points,
            frame_width_bits_minus_1,
            frame_height_bits_minus_1,
            max_frame_width_minus_1,
            max_frame_height_minus_1,
            frame_id_numbers_present_flag,
            delta_frame_id_length_minus_2,
            additional_frame_id_length_minus_1,
            use_128x128_superblock,
            enable_filter_intra,
            enable_intra_edge_filter,
            enable_interintra_compound,
            enable_masked_compound,
            enable_warped_motion,
            enable_dual_filter,
            enable_order_hint,
            enable_jnt_comp,
            enable_ref_frame_mvs,
            seq_force_screen_content_tools,
            seq_force_integer_mv,
            order_hint_bits,
            enable_superres,
            enable_cdef,
            enable_restoration,
            color_config,
            film_grain_params_present,
        })
    }

    /// idLen: the width of frame ids when frame_id_numbers_present_flag.
    pub fn frame_id_length(&self) -> u32 {
        u32::from(self.additional_frame_id_length_minus_1)
            + u32::from(self.delta_frame_id_length_minus_2)
            + 3
    }

    /// get_relative_dist(a, b) of section 7.12.1.
    pub fn relative_dist(&self, a: u32, b: u32) -> i32 {
        if !self.enable_order_hint {
            return 0;
        }
        let bits = u32::from(self.order_hint_bits);
        let diff = a as i32 - b as i32;
        let m = 1i32 << (bits - 1);
        (diff & (m - 1)) - (diff & m)
    }

    /// The sequence header semantics allow a repeated header only when it
    /// is identical; a different one starts a new coded video sequence.
    pub fn same_sequence(&self, other: &Self) -> bool {
        self == other
    }
}

fn read_color_config(r: &mut BitReader<'_>, seq_profile: u8) -> Result<ColorConfig, Error> {
    let high_bitdepth = r.flag()?;
    let bit_depth = if seq_profile == 2 && high_bitdepth {
        if r.flag()? { 12 } else { 10 }
    } else if high_bitdepth {
        10
    } else {
        8
    };
    let mono_chrome = seq_profile != 1 && r.flag()?;
    let color_description_present_flag = r.flag()?;
    // CP_UNSPECIFIED, TC_UNSPECIFIED, MC_UNSPECIFIED
    let (mut color_primaries, mut transfer_characteristics, mut matrix_coefficients) = (2, 2, 2);
    if color_description_present_flag {
        color_primaries = r.f(8)? as u8;
        transfer_characteristics = r.f(8)? as u8;
        matrix_coefficients = r.f(8)? as u8;
    }
    let mut c = ColorConfig {
        bit_depth,
        mono_chrome,
        color_description_present_flag,
        color_primaries,
        transfer_characteristics,
        matrix_coefficients,
        color_range: false,
        subsampling_x: true,
        subsampling_y: true,
        chroma_sample_position: 0, // CSP_UNKNOWN
        separate_uv_delta_q: false,
    };
    if mono_chrome {
        c.color_range = r.flag()?;
        return Ok(c);
    }
    // CP_BT_709, TC_SRGB, MC_IDENTITY
    if color_primaries == 1 && transfer_characteristics == 13 && matrix_coefficients == 0 {
        c.color_range = true;
        c.subsampling_x = false;
        c.subsampling_y = false;
    } else {
        c.color_range = r.flag()?;
        match seq_profile {
            0 => {}
            1 => {
                c.subsampling_x = false;
                c.subsampling_y = false;
            }
            _ => {
                if bit_depth == 12 {
                    c.subsampling_x = r.flag()?;
                    c.subsampling_y = c.subsampling_x && r.flag()?;
                } else {
                    c.subsampling_y = false;
                }
            }
        }
        if c.subsampling_x && c.subsampling_y {
            c.chroma_sample_position = r.f(2)? as u8;
        }
    }
    c.separate_uv_delta_q = r.flag()?;
    Ok(c)
}
