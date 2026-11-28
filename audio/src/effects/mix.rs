//! Effect buffer mapping and revision-specific surround channel ordering.
use crate::{
    Error,
    audren::{EffectIn, MixIn},
    mixer::fx_state::EffectSlot,
    wire_read::u16_at,
};

pub(crate) fn apply(
    buf: &mut [f32],
    frame: usize,
    offset: &[i32],
    mix_id: i32,
    mixes: &[MixIn],
    effect: &EffectIn,
    slot: &mut EffectSlot,
    revision: u32,
) -> Result<(), Error> {
    let channels = u16_at(&effect.specific, 14)? as usize;
    if !(1..=6).contains(&channels) || (effect.kind == 5 && !matches!(channels, 1 | 2 | 4 | 6)) {
        return if effect.enabled == 0 {
            Ok(())
        } else {
            Err(Error::Rejected("audio DSP effect channels"))
        };
    }
    let mix = usize::try_from(mix_id).map_err(|_| Error::Rejected("audio DSP mix id"))?;
    let limit = mixes
        .get(mix)
        .ok_or(Error::Rejected("audio DSP mix id"))?
        .buffer_count;
    let base = *offset
        .get(mix)
        .ok_or(Error::Rejected("audio DSP mix offset"))?;
    let mut input = [0; 6];
    let mut output = [0; 6];
    for c in 0..channels {
        let remap = channels == 6
            && ((effect.kind == 3 && revision < 11)
                || (matches!(effect.kind, 4 | 5) && revision >= 11));
        let index = if remap { [0, 1, 4, 5, 2, 3][c] } else { c };
        input[c] = start(buf.len(), frame, base, limit, effect.specific[index])?;
        output[c] = start(buf.len(), frame, base, limit, effect.specific[6 + index])?;
    }
    if effect.enabled == 0 {
        for c in 0..channels {
            if input[c] != output[c] {
                buf.copy_within(input[c]..input[c] + frame, output[c]);
            }
        }
        return Ok(());
    }
    if effect.kind == 5 {
        let param = slot
            .reverb_param
            .ok_or(Error::Rejected("audio reverb parameters missing"))?;
        if slot.reverb.is_none() {
            slot.reverb = Some(crate::reverb::Reverb3d::create(&param)?);
        } else if slot.reverb_pending {
            slot.reverb.as_mut().unwrap().update(&param)?;
        }
        slot.reverb_pending = false;
    } else {
        slot.dsp
            .as_mut()
            .ok_or(Error::Rejected("audio DSP effect state missing"))?
            .begin_frame();
    }
    for k in 0..frame {
        let mut x = [0.0; 6];
        let mut y = [0.0; 6];
        for c in 0..channels {
            x[c] = buf[input[c] + k];
        }
        if effect.kind == 5 {
            slot.reverb.as_mut().unwrap().process(&x, &mut y);
        } else {
            y = slot.dsp.as_mut().unwrap().process(&x);
        }
        for c in 0..channels {
            if effect.kind == 5 && channels == 6 && c == 4 {
                // Add at write time, including when mapped outputs alias.
                buf[output[c] + k] += y[c];
            } else {
                buf[output[c] + k] = y[c];
            }
        }
    }
    Ok(())
}

fn start(len: usize, frame: usize, base: i32, limit: i32, index: u8) -> Result<usize, Error> {
    if i32::from(index) >= limit {
        return Err(Error::Rejected("audio DSP effect buffer index"));
    }
    let channel = base
        .checked_add(i32::from(index))
        .and_then(|v| usize::try_from(v).ok());
    let start = channel
        .and_then(|v| v.checked_mul(frame))
        .ok_or(Error::Rejected("audio DSP buffer range"))?;
    if start.checked_add(frame).is_none_or(|end| end > len) {
        return Err(Error::Rejected("audio DSP buffer range"));
    }
    Ok(start)
}
