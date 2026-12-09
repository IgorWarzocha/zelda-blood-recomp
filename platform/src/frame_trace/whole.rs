//! Duration-based overview; event admission is shared with bounded captures.
use std::time::Duration;

pub(super) fn duration() -> Result<Option<Duration>, String> {
    let Some(value) = std::env::var_os("ZELDA_FRAME_CAUSAL_WHOLE_SECONDS") else {
        return Ok(None);
    };
    let seconds = value.to_str().and_then(|value| value.parse::<u64>().ok());
    match seconds {
        Some(seconds @ 1..=120) => Ok(Some(Duration::from_secs(seconds))),
        _ => Err(format!(
            "invalid ZELDA_FRAME_CAUSAL_WHOLE_SECONDS={value:?}; expected 1..=120"
        )),
    }
}

pub(super) fn on_trigger(
    duration: Option<Duration>,
    trigger: Option<&std::path::Path>,
) -> Result<bool, String> {
    let Some(value) = std::env::var_os("ZELDA_FRAME_CAUSAL_WHOLE_ON_TRIGGER") else {
        return Ok(false);
    };
    if value.to_str() != Some("1") {
        return Err(format!(
            "invalid ZELDA_FRAME_CAUSAL_WHOLE_ON_TRIGGER={value:?}; expected 1 when present"
        ));
    }
    if duration.is_none() || trigger.is_none_or(|path| path.as_os_str().is_empty()) {
        return Err(
            "ZELDA_FRAME_CAUSAL_WHOLE_ON_TRIGGER requires valid WHOLE_SECONDS and nonempty ZELDA_FRAME_CAUSAL_TRIGGER".into()
        );
    }
    Ok(true)
}
