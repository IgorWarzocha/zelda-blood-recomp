//! Guest HID and audio SDK calls. No SDL subsystem or window ownership here.

mod npad;
mod npad_publication;
mod opus;
mod video;
mod video_codec;
mod video_events;
mod video_output;
mod video_pool;
mod video_table;

pub(crate) use video_table::OVERRIDES as VIDEO_OVERRIDES;

use host_cb::HostEntry;

pub(crate) struct State {
    npad: input::sdk::Controller,
    npad_publication: Option<npad_publication::Capture>,
    opus: audio::opus::Registry,
    video: std::sync::Arc<std::sync::Mutex<video::State>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            npad: input::sdk::Controller::default(),
            npad_publication: None,
            opus: audio::opus::Registry::new(),
            video: std::sync::Arc::new(std::sync::Mutex::new(video::State::default())),
        }
    }
}

impl State {
    pub(crate) fn with_symbols(
        symbols: &rt_module::SymbolTable,
    ) -> Result<Self, crate::fault::BootFault> {
        Ok(Self {
            npad_publication: npad_publication::Capture::open().map_err(|error| {
                crate::fault::BootFault::Media {
                    detail: format!("opening ZELDA_NPAD_PUBLICATION: {error}"),
                }
            })?,
            video: std::sync::Arc::new(std::sync::Mutex::new(video::State::with_symbols(symbols)?)),
            ..Self::default()
        })
    }
}

pub(crate) const OVERRIDES: &[HostEntry] = &[
    HostEntry {
        name: "_ZN2nn3hid14InitializeNpadEv",
        function: npad::initialize,
    },
    HostEntry {
        name: "_ZN2nn3hid22SetSupportedNpadIdTypeEPKjm",
        function: npad::supported_ids,
    },
    HostEntry {
        name: "_ZN2nn3hid24SetSupportedNpadStyleSetENS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE",
        function: npad::supported_styles,
    },
    HostEntry {
        name: "_ZN2nn3hid15GetNpadStyleSetERKj",
        function: npad::style_set,
    },
    HostEntry {
        name: "_ZN2nn3hid13GetNpadStatesEPNS0_16NpadFullKeyStateEiRKj",
        function: npad::full_key,
    },
    HostEntry {
        name: "_ZN2nn3hid13GetNpadStatesEPNS0_17NpadHandheldStateEiRKj",
        function: npad::handheld,
    },
    HostEntry {
        name: "_ZN2nn3hid13GetNpadStatesEPNS0_16NpadJoyDualStateEiRKj",
        function: npad::joy_dual,
    },
    HostEntry {
        name: "_ZN2nn3hid13GetNpadStatesEPNS0_16NpadJoyLeftStateEiRKj",
        function: npad::joy_left,
    },
    HostEntry {
        name: "_ZN2nn3hid13GetNpadStatesEPNS0_17NpadJoyRightStateEiRKj",
        function: npad::joy_right,
    },
    HostEntry {
        name: "_ZN2nn3hid18SetNpadJoyHoldTypeENS0_15NpadJoyHoldTypeE",
        function: npad::hold_type,
    },
    HostEntry {
        name: "_ZN2nn3hid14DisconnectNpadERKj",
        function: npad::disconnect,
    },
    HostEntry {
        name: "_ZN2nn3hid21ShowControllerSupportEPNS0_27ControllerSupportResultInfoERKNS0_20ControllerSupportArgE",
        function: npad::controller_support,
    },
    HostEntry {
        name: "_ZN2nn5codec36GetHardwareOpusDecoderWorkBufferSizeEiii",
        function: opus::work_size,
    },
    HostEntry {
        name: "_ZN2nn5codec29InitializeHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeEiiPvmi",
        function: opus::initialize,
    },
    HostEntry {
        name: "_ZN2nn5codec27FinalizeHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeE",
        function: opus::finalize,
    },
    HostEntry {
        name: "_ZN2nn5codec32GetHardwareOpusDecoderSampleRateEPKNS0_23HardwareOpusDecoderTypeE",
        function: opus::sample_rate,
    },
    HostEntry {
        name: "_ZN2nn5codec34GetHardwareOpusDecoderChannelCountEPKNS0_23HardwareOpusDecoderTypeE",
        function: opus::channel_count,
    },
    HostEntry {
        name: "_ZN2nn5codec24ResetHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeE",
        function: opus::reset,
    },
    HostEntry {
        name: "_ZN2nn5codec33DecodeOpusInterleavedWithHardwareEPNS0_23HardwareOpusDecoderTypeEPmPiPsmPKvm",
        function: opus::decode,
    },
    HostEntry {
        name: "_ZN2nn3hid18StartSixAxisSensorERKNS0_19SixAxisSensorHandleE",
        function: npad::sensor_start,
    },
    HostEntry {
        name: "_ZN2nn3hid25SetGyroscopeZeroDriftModeERKNS0_19SixAxisSensorHandleERKNS0_22GyroscopeZeroDriftModeE",
        function: npad::sensor_zero_drift,
    },
    HostEntry {
        name: "_ZN2nn3hid22GetSixAxisSensorStatesEPNS0_18SixAxisSensorStateEiRKNS0_19SixAxisSensorHandleE",
        function: npad::sensor_states_public,
    },
    HostEntry {
        name: "_ZN2nn3hid18SendVibrationValueERKNS0_21VibrationDeviceHandleERKNS0_14VibrationValueE",
        function: npad::vibration_send,
    },
    HostEntry {
        name: "_ZN2nn3hid25InitializeVibrationDeviceERKNS0_21VibrationDeviceHandleE",
        function: npad::vibration_initialize,
    },
    HostEntry {
        name: "_ZN2nn3hid22GetVibrationDeviceInfoEPNS0_19VibrationDeviceInfoERKNS0_21VibrationDeviceHandleE",
        function: npad::vibration_info,
    },
    HostEntry {
        name: "_ZN2nn3hid21InitializeTouchScreenEv",
        function: npad::touch_initialize,
    },
    HostEntry {
        name: "_ZN2nn3hid19GetTouchScreenStateILm1EEEvPNS0_16TouchScreenStateIXT_EEE",
        function: npad::touch_state,
    },
    HostEntry {
        name: "_ZN2nn3hid28SetNpadJoyAssignmentModeDualERKj",
        function: npad::joy_assignment,
    },
    HostEntry {
        name: "_ZN2nn3hid30SetNpadJoyAssignmentModeSingleERKjNS0_17NpadJoyDeviceTypeE",
        function: npad::joy_assignment,
    },
    HostEntry {
        name: "_ZN2nn3hid23MergeSingleJoyAsDualJoyERKjS2_",
        function: npad::joy_assignment,
    },
    HostEntry {
        name: "_ZN2nn3hid15InitializeMouseEv",
        function: npad::initialize_mouse,
    },
    HostEntry {
        name: "_ZN2nn3hid18InitializeKeyboardEv",
        function: npad::initialize_keyboard,
    },
    HostEntry {
        name: "_ZN2nn3hid14GetMouseStatesEPNS0_10MouseStateEi",
        function: npad::mouse_states,
    },
    HostEntry {
        name: "_ZN2nn3hid16GetKeyboardStateEPNS0_13KeyboardStateE",
        function: npad::keyboard_state,
    },
    HostEntry {
        name: "_ZN2nn3hid25GetVibrationDeviceHandlesEPNS0_21VibrationDeviceHandleEiRKjNS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE",
        function: npad::vibration_handles,
    },
    HostEntry {
        name: "_ZN2nn3hid23GetSixAxisSensorHandlesEPNS0_19SixAxisSensorHandleEiRKjNS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE",
        function: npad::sensor_handles,
    },
    HostEntry {
        name: "_ZN2nn3hid6detail25InitializeVibrationDeviceERKNS0_21VibrationDeviceHandleE",
        function: npad::vibration_initialize,
    },
    HostEntry {
        name: "_ZN2nn3hid6detail18SendVibrationValueERKNS0_21VibrationDeviceHandleERKNS0_14VibrationValueE",
        function: npad::vibration_send,
    },
    HostEntry {
        name: "_ZN2nn3hid6detail19SendVibrationValuesEPKNS0_21VibrationDeviceHandleEPKNS0_14VibrationValueEi",
        function: npad::vibration_send_many,
    },
    HostEntry {
        name: "_ZN2nn3hid6detail23GetActualVibrationValueEPNS0_14VibrationValueERKNS0_21VibrationDeviceHandleE",
        function: npad::vibration_actual,
    },
    HostEntry {
        name: "_ZN2nn3hid6detail22GetVibrationDeviceInfoEPNS0_19VibrationDeviceInfoERKNS0_21VibrationDeviceHandleE",
        function: npad::vibration_info,
    },
    HostEntry {
        name: "_ZN2nn3hid6detail24IsVibrationDeviceMountedEPbRKNS0_21VibrationDeviceHandleE",
        function: npad::vibration_mounted,
    },
    HostEntry {
        name: "_ZN2nn3hid29IsOunceVibrationDeviceMountedERKNS0_21VibrationDeviceHandleE",
        function: npad::ounce_vibration_mounted,
    },
    HostEntry {
        name: "_ZN2nn3hid6detail20IsVibrationPermittedEPb",
        function: npad::vibration_permitted,
    },
    HostEntry {
        name: "_ZN2nn3hid6detail15PermitVibrationEb",
        function: npad::vibration_permit,
    },
    HostEntry {
        name: "_ZN2nn3hid6detail18StartSixAxisSensorERKNS0_19SixAxisSensorHandleE",
        function: npad::sensor_start,
    },
    HostEntry {
        name: "_ZN2nn3hid6detail17StopSixAxisSensorERKNS0_19SixAxisSensorHandleE",
        function: npad::sensor_stop,
    },
    HostEntry {
        name: "_ZN2nn3hid6detail22GetSixAxisSensorStatesEPiPNS0_18SixAxisSensorStateEiRKNS0_19SixAxisSensorHandleE",
        function: npad::sensor_states,
    },
    HostEntry {
        name: "_ZN2nn3hid6detail21GetSixAxisSensorStateEPNS0_18SixAxisSensorStateERKNS0_19SixAxisSensorHandleE",
        function: npad::sensor_state,
    },
];

fn fail(detail: String) {
    crate::active::with_rest(|rest| {
        if rest.error.is_none() {
            rest.error = Some(crate::fault::BootFault::Media { detail });
        }
    });
}
