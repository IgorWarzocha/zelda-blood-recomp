use input::sdk::Operation;

use crate::active;

fn call(cpu: *mut cpu::Cpu, operation: Operation) {
    // SAFETY: host dispatch supplies its live, exclusively borrowed register file.
    let Some(cpu) = (unsafe { cpu.as_mut() }) else {
        return;
    };
    let (media, space) = active::with_rest(|rest| (rest.media.clone(), rest.space.clone()));
    let result = (|| {
        let mut media = media
            .lock()
            .map_err(|_| "media lock poisoned".to_string())?;
        let mut space = space
            .lock()
            .map_err(|_| "guest memory lock poisoned".to_string())?;
        media
            .npad
            .call(
                operation,
                [cpu.x[0], cpu.x[1], cpu.x[2], cpu.x[3]],
                &mut space,
            )
            .map_err(|error| error.to_string())
    })();
    match result {
        Ok(value) => cpu.x[0] = value,
        Err(error) => super::fail(error),
    }
}

macro_rules! wrapper {
    ($name:ident, $operation:ident) => {
        pub(super) extern "C" fn $name(cpu: *mut cpu::Cpu) {
            call(cpu, Operation::$operation);
        }
    };
}

wrapper!(initialize, Initialize);
wrapper!(supported_ids, SupportedIds);
wrapper!(supported_styles, SupportedStyles);
wrapper!(style_set, StyleSet);
wrapper!(full_key, FullKeyStates);
wrapper!(handheld, HandheldStates);
wrapper!(joy, JoyStates);
wrapper!(hold_type, HoldType);
wrapper!(disconnect, Disconnect);
wrapper!(controller_support, ControllerSupport);

wrapper!(sensor_start, SensorStart);
wrapper!(sensor_zero_drift, SensorZeroDrift);
wrapper!(sensor_states_public, SensorStatesPublic);
wrapper!(vibration_send, VibrationSend);
wrapper!(vibration_initialize, VibrationInitialize);
wrapper!(vibration_info, VibrationInfo);
wrapper!(touch_initialize, InitializeTouch);
wrapper!(touch_state, TouchState);
wrapper!(joy_assignment, JoyAssignment);
wrapper!(initialize_mouse, InitializeMouse);
wrapper!(initialize_keyboard, InitializeKeyboard);
wrapper!(mouse_states, MouseStates);
wrapper!(keyboard_state, KeyboardState);
wrapper!(vibration_handles, VibrationHandles);
wrapper!(sensor_handles, SensorHandles);
wrapper!(vibration_send_many, VibrationSendMany);
wrapper!(vibration_actual, VibrationActual);
wrapper!(vibration_mounted, VibrationMounted);
wrapper!(vibration_permitted, VibrationPermitted);
wrapper!(vibration_permit, VibrationPermit);
wrapper!(sensor_stop, SensorStop);
wrapper!(sensor_states, SensorStates);
wrapper!(sensor_state, SensorState);
