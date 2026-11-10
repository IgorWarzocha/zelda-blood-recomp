use super::{sdk, vi};
use host_cb::HostEntry;

macro_rules! entries {
    ($($name:literal => $function:path),* $(,)?) => { &[$(HostEntry { name: $name, function: $function }),*] };
}

pub(crate) static OVERRIDES: &[HostEntry] = entries![
    "_ZN2nv20SetGraphicsAllocatorEPFPvmmS0_EPFvS0_S0_EPFS0_S0_mS0_ES0_" => sdk::allocator,
    "_ZN2nv28SetGraphicsDevtoolsAllocatorEPFPvmmS0_EPFvS0_S0_EPFS0_S0_mS0_ES0_" => sdk::devtools,
    "_ZN2nv18InitializeGraphicsEPvm" => sdk::initialize,
    "_ZN2nv9InitCheckEv" => sdk::init_check,
    "_ZN2nn2vi10InitializeEv" => vi::initialize,
    "_ZN2nn2vi18OpenDefaultDisplayEPPNS0_7DisplayE" => vi::open_display,
    "_ZN2nn2vi11CreateLayerEPPNS0_5LayerEPNS0_7DisplayE" => vi::create_layer,
    "_ZN2nn2vi15GetNativeWindowEPPvPNS0_5LayerE" => vi::native_window,
    "_ZN2nn2vi20GetDisplayVsyncEventEPNS_2os15SystemEventTypeEPNS0_7DisplayE" => vi::vsync,
    "_ZN2nn2vi21QueryDisplayHdrStatusEPbPNS0_15HdrOutputFormatEPtPKNS0_7DisplayE" => vi::hdr_status,
    "_ZN2nn2vi25QueryDisplayHdrPaperWhiteEPtPKNS0_7DisplayE" => vi::paper_white,
    "_ZN2nn2vi24QueryDisplayVrrSupportedEPbPKNS0_7DisplayE" => vi::vrr,
    "_ZN2nn2vi23SetDisplayVrrCapabilityEPNS0_7DisplayEb" => vi::display_hint,
    "_ZN2nn2vi28SetLayerExtendedSwapIntervalEPNS0_5LayerEii" => vi::layer_hint,
    "_ZN2nn2vi30ClearLayerExtendedSwapIntervalEPNS0_5LayerE" => vi::layer_hint,
    "_ZN2nn2vi52SetLayerNextHdrExtendedContentLuminanceRangeMetadataEPNS0_5LayerEtt" => vi::layer_hint,
    "_ZN2nn2vi52SetLayerNextHdrStandardContentLuminanceRangeMetadataEPNS0_5LayerEtt" => vi::layer_hint,
    "nvnBootstrapLoader" => sdk::bootstrap,
];
