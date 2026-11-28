//! Parameter updates happen once per SDK update; histories persist across render frames.
use super::{CompressorParam, DelayParam, EffectDsp, ReverbParam};
use crate::{Error, audren::EffectIn, mixer::fx_state::EffectSlot, wire_copy::read_wire};

pub(crate) fn update(effect: &EffectIn, slot: &mut EffectSlot, revision: u32) -> Result<(), Error> {
    match effect.kind {
        3 => {
            let p: DelayParam = read_wire(&effect.specific)?;
            let old: DelayParam = read_wire(&slot.wire)?;
            if p.status == 0
                || p.channels != old.channels
                || p.sample_rate != old.sample_rate
                || p.delay_max != old.delay_max
            {
                slot.dsp = None;
            }
            if effect.enabled != 0 && p.channels != 0 {
                if let Some(s) = &mut slot.dsp {
                    s.update_delay(&p)?;
                } else {
                    slot.dsp = Some(EffectDsp::delay(&p, revision)?);
                }
            }
        }
        4 => {
            let p: ReverbParam = read_wire(&effect.specific)?;
            let old: ReverbParam = read_wire(&slot.wire)?;
            if p.status == 0 || p.channels != old.channels || p.sample_rate != old.sample_rate {
                slot.dsp = None;
            }
            if effect.enabled != 0 && p.channels != 0 {
                if let Some(s) = &mut slot.dsp {
                    s.update_reverb(&p)?;
                } else {
                    slot.dsp = Some(EffectDsp::reverb(&p, revision)?);
                }
            }
        }
        9 => {
            let p: CompressorParam = read_wire(&effect.specific)?;
            let old: CompressorParam = read_wire(&slot.wire)?;
            if p.status == 0 || p.channels != old.channels {
                slot.dsp = None;
            }
            if effect.enabled != 0 && p.channels != 0 {
                if let Some(s) = &mut slot.dsp {
                    s.update_compressor(&p)?;
                } else {
                    slot.dsp = Some(EffectDsp::compressor(&p, revision)?);
                }
            }
        }
        _ => slot.dsp = None,
    }
    if effect.kind == 5 {
        let p: crate::reverb::Param = read_wire(&effect.specific)?;
        if slot
            .reverb_param
            .is_some_and(|old| old.sample_rate != p.sample_rate)
        {
            slot.reverb = None;
        }
        if slot.wire[..72] != effect.specific[..72] || p.status < 2 || slot.reverb_param.is_none() {
            slot.reverb_pending = true;
        }
        slot.reverb_param = Some(p);
    } else {
        slot.reverb = None;
        slot.reverb_param = None;
        slot.reverb_pending = false;
    }
    Ok(())
}
