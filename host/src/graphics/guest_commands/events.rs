//! CPU calls use canonical atomic storage; recorded signals retain native words.
use super::{BootFault, Call, GuestDevice, State, add, fault};
use crate::{
    active,
    graphics::{guest_memory::EventWord, native_backend::publish_native_cpu_range},
};

use std::sync::{Arc, OnceLock};

pub(super) struct Event {
    pool: u64,
    offset: u64,
    word: EventWord,
}

#[derive(Clone)]
pub(super) enum Action {
    Wait {
        word: EventWord,
        wrap: bool,
        value: u32,
    },
    Signal {
        word: EventWord,
        add: bool,
        value: u32,
        native: Arc<OnceLock<nvn::Program>>,
    },
}

impl Action {
    pub(super) fn decode(state: &State, call: &Call<'_>, name: &str) -> Result<Self, BootFault> {
        let x = call.cpu.x;
        let event = state
            .events
            .get(&x[1])
            .ok_or_else(|| fault(("invalid NVN event", x[1])))?;
        let word = event.word.clone();
        if name == "nvnCommandBufferWaitEvent" {
            Ok(Self::Wait {
                word,
                wrap: mode(x[2])?,
                value: x[3] as u32,
            })
        } else {
            if x[3] > 2 || x[4] & !1 != 0 {
                return Err(fault((
                    "unsupported NVN event signal location or flags",
                    x[3],
                    x[4],
                )));
            }
            // The original word is updated by a native queue operation. The
            // command owner retains its qualified program through every replay.
            Ok(Self::Signal {
                word,
                add: mode(x[2])?,
                value: x[5] as u32,
                native: Arc::new(OnceLock::new()),
            })
        }
    }

    pub(super) fn word(&self) -> &EventWord {
        match self {
            Self::Wait { word, .. } | Self::Signal { word, .. } => word,
        }
    }

    pub(super) fn signal_program(
        &self,
        device: &mut nvn::Device,
        space: &crate::map::SharedSpace,
    ) -> Result<nvn::Program, BootFault> {
        let Self::Signal {
            word,
            add,
            value,
            native,
        } = self
        else {
            unreachable!("event wait is not a signal")
        };
        // Liveness and current logical permission are admission facts even when
        // the immutable command lends its original native program.
        let storage = word.signal_storage(device, space)?;
        if let Some(program) = native.get() {
            return Ok(program.clone());
        }
        let program = device.event_signal(&storage, *add, *value).map_err(fault)?;
        let _ = native.set(program.clone());
        Ok(program)
    }

    pub(super) fn observe_wait(
        &self,
        queue: u32,
        tail: Option<u64>,
        space: &crate::map::SharedSpace,
        owner: &crate::graphics::guest_memory::Resources,
    ) -> Result<Option<(u32, bool)>, BootFault> {
        let result = match self {
            Self::Wait { word, wrap, value } => word
                .read(space, owner)?
                .map(|current| (current, matches_wait(current, *value, *wrap))),
            Self::Signal { .. } => unreachable!("recorded signals execute on the device"),
        };
        let (value, mode) = match self {
            Self::Wait { value, wrap, .. } => (*value, *wrap),
            Self::Signal { .. } => unreachable!("recorded signals execute on the device"),
        };
        let ready = result.map(|(_, ready)| ready);
        platform::frame_trace::event(
            "nvn_event",
            format_args!(
                "word={} signal={} ready={ready:?} queue_identity={queue} tail={tail:?} value={value} mode={mode}",
                self.word().address(),
                matches!(self, Self::Signal { .. })
            ),
        );
        Ok(result)
    }
}

pub(super) fn matches_wait(current: u32, expected: u32, wrap: bool) -> bool {
    if wrap {
        current.wrapping_sub(expected) as i32 >= 0
    } else {
        current == expected
    }
}

fn mode(raw: u64) -> Result<bool, BootFault> {
    match raw {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(fault(("invalid NVN event mode", raw))),
    }
}

fn publish(call: &mut Call<'_>, word: &EventWord) -> Result<bool, BootFault> {
    let address = word.address();
    call.defer_host_retry(move || publish_native_cpu_range(address, 4))?;
    Ok(true)
}

pub(super) fn invoke(
    guest: &mut GuestDevice,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    let x = call.cpu.x;
    let space = active::with_rest(|rest| rest.space.clone());
    let events = &mut guest.commands.events;
    let open = || {
        events
            .get(&x[0])
            .ok_or_else(|| fault(("invalid NVN event", x[0])))
    };
    match name {
        "nvnEventBuilderSetDefaults" => call.write(x[0], &[0; 16])?,
        "nvnEventBuilderSetStorage" => {
            let mut bytes = [0; 16];
            bytes[..8].copy_from_slice(&x[1].to_le_bytes());
            bytes[8..].copy_from_slice(&x[2].to_le_bytes());
            call.write(x[0], &bytes)?;
        }
        "nvnEventBuilderGetMemoryPool" => {
            call.cpu.x[0] = u64::from_le_bytes(call.read_array(x[0])?);
        }
        "nvnEventBuilderGetMemoryOffset" => {
            call.cpu.x[0] = u64::from_le_bytes(call.read_array(add(x[0], 8)?)?);
        }
        "nvnEventBuilderGetStorage" => {
            let [pool, offset] = storage(call, x[0])?;
            call.write(x[1], &pool.to_le_bytes())?;
            call.write(x[2], &offset.to_le_bytes())?;
        }
        "nvnEventInitialize" => {
            if events.contains_key(&x[0]) {
                return Err(fault(("NVN event already initialized", x[0])));
            }
            let [pool, offset] = storage(call, x[1])?;
            let word = if pool != 0 && offset <= i64::MAX as u64 {
                guest.resources.event_word(pool, offset)?
            } else {
                None
            };
            let Some(word) = word else {
                call.cpu.x[0] = 0;
                return Ok(true);
            };
            let mut bytes = [0; 16];
            bytes[..4].copy_from_slice(b"EVNT");
            bytes[8..].copy_from_slice(&word.address().to_le_bytes());
            call.write(x[0], &bytes)?;
            // Initialization attaches to the current value; it does not clear.
            events.insert(x[0], Event { pool, offset, word });
            call.cpu.x[0] = 1;
        }
        "nvnEventFinalize" => {
            open()?;
            call.write(x[0], &[0; 4])?;
            events.remove(&x[0]);
        }
        "nvnEventGetMemoryPool" => call.cpu.x[0] = open()?.pool,
        "nvnEventGetMemoryOffset" => call.cpu.x[0] = open()?.offset,
        "nvnEventGetValue" => {
            let word = &open()?.word;
            if let Some(value) = word.read(&space, &guest.resources)? {
                call.cpu.x[0] = u64::from(value);
            } else {
                return publish(call, word);
            }
        }
        "nvnEventSignal" => {
            let word = &open()?.word;
            if word.signal(&space, mode(x[1])?, x[2] as u32)?.is_none() {
                return publish(call, word);
            }
            guest.commands.wake.notify();
            platform::frame_trace::event(
                "nvn_cpu_signal",
                format_args!(
                    "word={} value={} mode={} object={}",
                    word.address(),
                    x[2] as u32,
                    x[1],
                    x[0],
                ),
            );
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn storage(call: &Call<'_>, address: u64) -> Result<[u64; 2], BootFault> {
    let bytes: [u8; 16] = call.read_array(address)?;
    Ok([
        u64::from_le_bytes(bytes[..8].try_into().unwrap()),
        u64::from_le_bytes(bytes[8..].try_into().unwrap()),
    ])
}
