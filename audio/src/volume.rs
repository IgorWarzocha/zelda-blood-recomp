//! Player gain is separate from the guest audio-device volume.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

fn shared() -> &'static AtomicU32 {
    static VOLUME: OnceLock<AtomicU32> = OnceLock::new();
    VOLUME.get_or_init(|| {
        let percent = std::env::var("TOTK_VOLUME")
            .ok()
            .and_then(|value| value.parse::<f32>().ok())
            .filter(|value| value.is_finite())
            .unwrap_or(100.0);
        AtomicU32::new((percent.clamp(0.0, 100.0) / 100.0).to_bits())
    })
}

/// Apply profile/menu volume without mutating the process environment while
/// audio and guest threads are running. Does not replace guest device gain.
pub fn set_master_volume(percent: f32) -> Result<(), crate::Error> {
    if !percent.is_finite() {
        return Err(crate::Error::InvalidArgument);
    }
    shared().store(
        (percent.clamp(0.0, 100.0) / 100.0).to_bits(),
        Ordering::Release,
    );
    Ok(())
}

pub(crate) fn gain() -> f32 {
    f32::from_bits(shared().load(Ordering::Acquire))
}
