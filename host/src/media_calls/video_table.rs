//! Only the game's AV1 codec path, its NV12 pools and backed sync-point events.

use super::{video_codec as c, video_events as e, video_pool as p};
use host_cb::HostEntry;

pub(crate) const OVERRIDES: &[HostEntry] = &[
    HostEntry {
        name: "_ZN2nn5codec5video10InitializeEv",
        function: c::video_initialize,
    },
    HostEntry {
        name: "_ZN2nn5codec5video8FinalizeEv",
        function: c::video_finalize,
    },
    HostEntry {
        name: "_ZN2nn5codec36InitializeAv1DecoderByTransferMemoryEPNS0_14Av1DecoderTypeEPvmmttjNS0_23VideoDecoderInputFormatENS0_24VideoDecoderOutputFormatENS0_22VideoDecoderOutputModeE",
        function: c::initialize_av1,
    },
    HostEntry {
        name: "_ZN2nn5codec18FinalizeAv1DecoderEPNS0_14Av1DecoderTypeE",
        function: c::finalize,
    },
    HostEntry {
        name: "_ZN2nn5codec15StartAv1DecoderEPNS0_14Av1DecoderTypeE",
        function: c::start_stop,
    },
    HostEntry {
        name: "_ZN2nn5codec14StopAv1DecoderEPNS0_14Av1DecoderTypeE",
        function: c::start_stop,
    },
    HostEntry {
        name: "_ZN2nn5codec15FlushAv1DecoderEPNS0_14Av1DecoderTypeE",
        function: c::flush,
    },
    HostEntry {
        name: "_ZN2nn5codec24RegisterAv1DecoderBufferEPNS0_14Av1DecoderTypeEjPNS0_25VideoDecoderImagePoolTypeEj",
        function: c::register,
    },
    HostEntry {
        name: "_ZN2nn5codec33GetAv1DecoderSubmissionReadyEventEPNS0_14Av1DecoderTypeE",
        function: c::ready,
    },
    HostEntry {
        name: "_ZN2nn5codec27SubmitAv1DecoderInputBufferEPmPNS0_14Av1DecoderTypeEPKvmNS_8TimeSpanEb",
        function: c::submit,
    },
    HostEntry {
        name: "_ZN2nn5codec29AcquireAv1DecoderOutputBufferEPjPNS_2gs16NativeSyncHandleEPNS0_14Av1DecoderTypeE",
        function: c::acquire,
    },
    HostEntry {
        name: "_ZN2nn5codec29ReleaseAv1DecoderOutputBufferEPNS0_14Av1DecoderTypeEjNS_2gs16NativeSyncHandleE",
        function: c::release,
    },
    HostEntry {
        name: "_ZN2nn5codec35GetAv1DecoderOutputBufferPropertiesEPtS1_S1_S1_PNS_8TimeSpanEPbPNS0_14Av1DecoderTypeEj",
        function: p::properties,
    },
    HostEntry {
        name: "_ZN2nn5codec26InitializeDecoderImagePoolEPNS0_25VideoDecoderImagePoolTypeEPvmRKNS0_27VideoDecoderImagePreferenceEjNS0_9CodecModeE",
        function: p::initialize,
    },
    HostEntry {
        name: "_ZN2nn5codec26InitializeDecoderImagePoolEPNS0_25VideoDecoderImagePoolTypeEPvmRKNS0_27VideoDecoderImagePreferenceEj",
        function: p::initialize_nomode,
    },
    HostEntry {
        name: "_ZN2nn5codec24FinalizeDecoderImagePoolEPNS0_25VideoDecoderImagePoolTypeE",
        function: p::finalize,
    },
    HostEntry {
        name: "_ZN2nn5codec31CalculateDecoderImagePoolBufferEPmS1_RKNS0_27VideoDecoderImagePreferenceEj",
        function: p::calculate,
    },
    HostEntry {
        name: "_ZN2nn5codec26ReadDecoderOutputImageNv12EPKNS0_25VideoDecoderImagePoolTypeEjttttPvmmS4_mm",
        function: p::read_nv12,
    },
    HostEntry {
        name: "_ZN2nn5codec36GetDecoderImagePoolNativeImageHandleEPKNS0_25VideoDecoderImagePoolTypeEj",
        function: p::native_image,
    },
    HostEntry {
        name: "_ZN2nn6syncpt3sdk16TryWaitSyncPointERKNS1_15SyncPointHandleE",
        function: e::try_point,
    },
    HostEntry {
        name: "_ZN2nn6syncpt3sdk20CreateSyncPointEventEPNS1_18SyncPointEventTypeE",
        function: e::create,
    },
    HostEntry {
        name: "_ZN2nn6syncpt3sdk25InitializeMultiWaitHolderEPNS_2os19MultiWaitHolderTypeEPNS1_18SyncPointEventTypeE",
        function: e::holder,
    },
    HostEntry {
        name: "_ZN2nn6syncpt3sdk21TryWaitSyncPointEventEPKNS1_18SyncPointEventTypeE",
        function: e::try_event,
    },
    HostEntry {
        name: "_ZN2nn6syncpt3sdk21RequestSyncPointEventEPNS1_18SyncPointEventTypeERKNS1_15SyncPointHandleE",
        function: e::request,
    },
    HostEntry {
        name: "_ZN2nn6syncpt3sdk20CancelSyncPointEventEPNS1_18SyncPointEventTypeE",
        function: e::cancel,
    },
    HostEntry {
        name: "_ZN2nn6syncpt3sdk21DestroySyncPointEventEPNS1_18SyncPointEventTypeE",
        function: e::cancel,
    },
];
