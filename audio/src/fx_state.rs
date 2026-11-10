//! Per-effect state owned by the mixer. Delay lines live with the effect that fills them.

#[derive(Clone, Debug)]
pub struct EffectSlot {
    pub dsp: Option<crate::effects::EffectDsp>,
    pub reverb: Option<crate::reverb::Reverb3d>,
    pub reverb_param: Option<crate::reverb::Param>,
    pub reverb_pending: bool,
    pub delay: Vec<f32>,
    pub detector: [f32; 6],
    pub compression: [f32; 6],
    pub peak: [f32; 6],
    pub minimum: [f32; 6],
    pub position: [i32; 6],
    pub delay_max: i32,
    pub channels: i32,
    pub kind: u8,
    pub wire: [u8; 0xa0],
    pub biquad_z: [[f32; 2]; 6],
    pub numerator: [f32; 3],
    pub denominator: [f32; 2],
    pub biquad_channels: u8,
}

impl EffectSlot {
    pub fn new() -> Self {
        Self {
            dsp: None,
            reverb: None,
            reverb_param: None,
            reverb_pending: false,
            delay: Vec::new(),
            detector: [0.0; 6],
            compression: [1.0; 6],
            peak: [0.0; 6],
            minimum: [1.0; 6],
            position: [0; 6],
            delay_max: 0,
            channels: 0,
            kind: 0,
            wire: [0; 0xa0],
            biquad_z: [[0.0; 2]; 6],
            numerator: [0.0; 3],
            denominator: [0.0; 2],
            biquad_channels: 0,
        }
    }
}

impl Default for EffectSlot {
    fn default() -> Self {
        Self::new()
    }
}
