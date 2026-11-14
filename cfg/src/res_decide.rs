//! Output and scene size chosen from `TOTK_OUTPUT_RES` and `TOTK_RENDER_SCALE`.
//!
//! TotK accepts `<width>x<height>` from 1280x720 through 7680x4320 and otherwise
//! keeps 1920x1080. Width and height are then made even. `game` is 5/6 of the
//! output. A percentage from 25 through 400 replaces that. Each side then stops
//! at 4096. OoT accepts only `game` and `1920x1080`.

use crate::error::{Error, Result};
use crate::settings::Settings;
use crate::text::{parse_f64_full, skip_space};

pub(crate) struct Decision {
    pub ow: u32,
    pub oh: u32,
    pub sw: u32,
    pub sh: u32,
    pub scene_set: bool,
    pub oot: bool,
}

pub(crate) fn decide(settings: &Settings, oot: bool) -> Result<Decision> {
    if oot {
        let mut size = oot_size(&settings.value("TOTK_OUTPUT_RES")?)?;
        let preset = crate::FsrPreset::from_settings(settings)?;
        if preset.enabled() && size.ow != 1920 {
            return Err(Error::FsrOutput);
        }
        if size.ow != 0 {
            let scene = preset.scene();
            size.sw = scene.width;
            size.sh = scene.height;
            size.scene_set = preset.enabled();
        }
        return Ok(size);
    }
    let (ow, oh) = accepted(&settings.value("TOTK_OUTPUT_RES")?).unwrap_or((1920, 1080));
    let (k, mut scene_set) = scale(&settings.value("TOTK_RENDER_SCALE")?);
    let sw = f64::from(ow) * k;
    let sh = f64::from(oh) * k;
    let fit = 1.0_f64.min(4096.0 / sw).min(4096.0 / sh);
    if fit < 1.0 {
        scene_set = true;
    }
    Ok(Decision {
        ow,
        oh,
        sw: (sw * fit + 0.5) as u32,
        sh: (sh * fit + 0.5) as u32,
        scene_set,
        oot: false,
    })
}

fn oot_size(text: &str) -> Result<Decision> {
    if text == "game" {
        return Ok(Decision {
            ow: 0,
            oh: 0,
            sw: 0,
            sh: 0,
            scene_set: false,
            oot: true,
        });
    }
    if text != "1920x1080" {
        return Err(Error::OutputRes);
    }
    Ok(Decision {
        ow: 1920,
        oh: 1080,
        sw: 1920,
        sh: 1080,
        scene_set: false,
        oot: true,
    })
}

fn scale(text: &str) -> (f64, bool) {
    if text == "game" {
        return (5.0 / 6.0, false);
    }
    match parse_f64_full(text) {
        Some(pct) if (25.0..=400.0).contains(&pct) => (pct / 100.0, true),
        _ => (5.0 / 6.0, false),
    }
}

fn accepted(text: &str) -> Option<(u32, u32)> {
    let (rest, width) = take_u32(skip_space(text))?;
    let rest = rest.strip_prefix('x')?;
    let (rest, height) = take_u32(rest)?;
    if !rest.is_empty() {
        return None;
    }
    if (1280..=7680).contains(&width) && (720..=4320).contains(&height) {
        Some((width & !1, height & !1))
    } else {
        None
    }
}

fn take_u32(text: &str) -> Option<(&str, u32)> {
    let text = skip_space(text);
    let bytes = text.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_digit() {
        return None;
    }
    let mut n: u64 = 0;
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        n = n
            .saturating_mul(10)
            .saturating_add(u64::from(bytes[i] - b'0'));
        if n > u64::from(u32::MAX) {
            return None;
        }
        i += 1;
    }
    Some((&text[i..], n as u32))
}
