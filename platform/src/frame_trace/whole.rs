//! Duration-based overview: retain queue/frame edges, not per-SVC telemetry.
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

pub(super) fn span(kind: &str) -> bool {
    matches!(
        kind,
        "replay_job"
            | "packet_analysis"
            | "packet_capture"
            | "native_enqueue"
            | "completion"
            | "physical_proof"
            | "cpu_visibility_request"
            | "present_source"
            | "video_nv12"
            | "video_acquire"
            | "video_decoder_acquire"
            | "video_decode_submit"
            | "video_plane_copy"
            | "video_submit"
            | "wsi_acquire"
            | "wsi_present"
    )
}

pub(super) fn event(kind: &str) -> bool {
    matches!(
        kind,
        "span_begin"
            | "span_end"
            | "capture_start"
            | "guest_present_publication"
            | "guest_present_complete"
            | "present_publication"
            | "present_complete"
            | "present_handoff"
            | "wsi_acquired"
            | "wsi_unavailable"
            | "wsi_result"
            | "job_enqueue"
            | "present_enqueue"
            | "replay_result"
            | "replay_cursor"
            | "job_native_binding"
            | "completion_result"
            | "physical_observed"
            | "event_wait"
            | "event_release"
            | "canonical_byte_dependency"
            | "ordered_scalar_readback"
            | "cpu_visibility_stage"
            | "cpu_visibility_release"
            | "cpu_copy_route"
            | "cpu_copy_prefix"
            | "cpu_visibility_avoided"
            | "video_delivered"
            | "video_submit_result"
            | "video_acquire_result"
            | "native_accept"
            | "native_dependencies"
            | "native_enqueue_result"
            | "gpu_clock"
            | "gpu_record"
            | "gpu_result"
            | "sealed"
            | "missing_edge"
            | "preparation_requested"
            | "preparation_enqueue"
    )
}
