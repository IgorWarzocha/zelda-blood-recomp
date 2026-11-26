//! Opt-in host telemetry. Guest clocks, completions and faults do not use it.

pub(crate) fn enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("ZELDA_AUDIO_DIAGNOSTICS").as_deref() == Ok("1"))
}
