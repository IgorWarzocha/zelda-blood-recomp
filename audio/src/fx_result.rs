//! Limiter and compressor statistics copied into the SDK effect status record.

use crate::fx_state::EffectSlot;

pub fn write(slot: Option<&EffectSlot>, output: &mut [u8]) {
    let Some(slot) = slot else { return };
    if slot.kind == 9 {
        if let Some(dsp) = &slot.dsp {
            dsp.statistics(output);
        }
        return;
    }
    if slot.kind != 7 || output.len() < 48 {
        return;
    }
    for (index, value) in slot.peak.iter().enumerate() {
        output[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    for (index, value) in slot.minimum.iter().enumerate() {
        let at = 24 + index * 4;
        output[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
}
