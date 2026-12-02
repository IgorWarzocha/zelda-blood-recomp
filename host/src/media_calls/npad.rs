use std::sync::atomic::{AtomicBool, Ordering};

use input::sdk::{NpadPublication, Operation};
use memory::GuestAddr;

use crate::active;

fn call(cpu: *mut cpu::Cpu, operation: Operation) {
    // SAFETY: host dispatch supplies its live, exclusively borrowed register file.
    let Some(cpu) = (unsafe { cpu.as_mut() }) else {
        return;
    };
    let args = [cpu.x[0], cpu.x[1], cpu.x[2], cpu.x[3]];
    let reads = operation.cpu_read_ranges(args);
    let (media, space) = active::with_rest(|rest| (rest.media.clone(), rest.space.clone()));
    let result = loop {
        let mut media = match media.lock() {
            Ok(media) => media,
            Err(_) => break Err("media lock poisoned".to_string()),
        };
        let mut space = match space.lock() {
            Ok(space) => space,
            Err(_) => break Err("guest memory lock poisoned".to_string()),
        };
        if guarded(&space, &reads, false) {
            drop(space);
            drop(media);
            if let Err(error) = crate::graphics::admit_cpu_ranges(cpu, &reads) {
                active::with_rest(|rest| rest.error = Some(error));
                return;
            }
            continue;
        }
        let writes = media.npad.cpu_write_ranges(operation, args, &space);
        if guarded(&space, &writes, true) {
            drop(space);
            drop(media);
            if let Err(error) = crate::graphics::admit_cpu_write_ranges(cpu, &writes) {
                active::with_rest(|rest| rest.error = Some(error));
                return;
            }
            continue;
        }
        // Only pure operand description repeats after an outside-owner wait.
        // The original operation executes once, with no gap for re-arming
        // guards between its final checks and actual reads/writes.
        let observed_operation = media
            .npad_publication
            .as_ref()
            .and_then(|_| super::npad_publication::operation_name(operation));
        let mut publication = observed_operation.map(|_| NpadPublication::IdReadFailed);
        let result = media
            .npad
            .call(operation, args, &mut space, publication.as_mut());
        if let (Some(name), Some(publication)) = (observed_operation, publication) {
            let before = platform::time::now_ns();
            let counter = crate::boot::ticks::observed();
            let after = platform::time::now_ns();
            // The bytes are already published. Keep the media lock for
            // recording order, not the guest mapping lock for file I/O.
            drop(space);
            if let Some(capture) = &mut media.npad_publication
                && let Err(error) = match (before, after) {
                    (Ok(before), Ok(after)) => {
                        capture.record([before, after], counter, name, args[1] as i32, publication)
                    }
                    (Err(error), _) | (_, Err(error)) => {
                        Err(std::io::Error::other(error.to_string()))
                    }
                }
            {
                eprintln!("ZELDA_NPAD_PUBLICATION: capture stopped: {error}");
                media.npad_publication = None;
            }
        }
        break result.map_err(|error| error.to_string());
    };
    match result {
        Ok(value) => cpu.x[0] = value,
        Err(error) => super::fail(error),
    }
}

fn guarded(space: &memory::AddressSpace, ranges: &[(u64, u64)], writes: bool) -> bool {
    ranges.iter().any(|&(address, bytes)| {
        let allowed = if writes {
            space.writable(GuestAddr::new(address), bytes)
        } else {
            space.readable(GuestAddr::new(address), bytes)
        };
        bytes != 0
            && address.checked_add(bytes).is_some()
            && allowed
            && space
                .cpu_guard()
                .is_some_and(|guard| guard.overlaps(address, bytes))
    })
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
wrapper!(joy_dual, JoyDualStates);
wrapper!(joy_left, JoyLeftStates);
wrapper!(joy_right, JoyRightStates);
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

/// `nn::hid::IsOunceVibrationDeviceMounted`.
///
/// Host controllers use the standard vibration path and have no Switch 2
/// actuator. The answer is false. An unanswered import made the SDK open a
/// hid service this runtime does not serve, and the process stopped. The
/// first call logs the handle the game passed.
pub(super) extern "C" fn ounce_vibration_mounted(cpu: *mut cpu::Cpu) {
    let Some(cpu) = (unsafe { cpu.as_mut() }) else {
        return;
    };
    if active::with_rest(|rest| rest.error.is_some()) {
        return;
    }
    let pointer = cpu.x[0];
    if pointer == 0 {
        super::fail("nn::hid::IsOunceVibrationDeviceMounted: null handle".into());
        return;
    }
    if let Err(error) = crate::graphics::admit_cpu_ranges(cpu, &[(pointer, 4)]) {
        active::with_rest(|rest| rest.error = Some(error));
        return;
    }
    let handle = match active::with_space(|space| {
        let mut bytes = [0u8; 4];
        space.read(GuestAddr::new(pointer), &mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }) {
        Ok(handle) => handle,
        Err(error) => {
            super::fail(error.to_string());
            return;
        }
    };
    static ASKED: AtomicBool = AtomicBool::new(false);
    if !ASKED.swap(true, Ordering::Relaxed) {
        eprintln!("hid: the game asked for a Switch 2 vibration device: none (handle {handle:#x})");
    }
    cpu.x[0] = 0;
}

wrapper!(vibration_permit, VibrationPermit);
wrapper!(sensor_stop, SensorStop);
wrapper!(sensor_states, SensorStates);
wrapper!(sensor_state, SensorState);
