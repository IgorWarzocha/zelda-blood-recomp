//! Host-coherent NVN events: CPU calls read/write guest RAM atomically and
//! GPU signals record directly via `DirectRecorder::event_signal`.
use super::{BootFault, Call, GuestDevice, add, fault};
use crate::{active, graphics::guest_memory::EventWord, map::SharedSpace};
use memory::GuestAddr;
use platform::fast_hash::FastHashMap;
use std::sync::{
    Arc, Mutex, RwLock,
    atomic::{AtomicU32, Ordering},
};

#[derive(Clone)]
pub(super) enum DeviceEvent {
    Open(Option<u32>),
    InFlight {
        value: Option<u32>,
        receipt: nvn::Submission,
    },
}

pub(super) enum WaitCheck {
    Ready,
    Blocked,
    FlushAndWait,
    WaitHost(nvn::Submission),
}

#[derive(Clone)]
pub(super) struct Event {
    pool: u64,
    offset: u64,
    word: EventWord,
}

/// Shared read-mostly mirror of initialized NVN events so command-buffer
/// event recording (`WaitEvent`/`SignalEvent`) and lock-free `nvnEventGetValue`
/// / `nvnEventSignal` fast paths do not contend on `owners.gpu`.
#[derive(Clone, Default)]
pub(in crate::graphics) struct SharedEvents {
    map: Arc<RwLock<FastHashMap<u64, Event>>>,
    pending_open_signals: Arc<AtomicU32>,
    device_events: Arc<Mutex<FastHashMap<u64, DeviceEvent>>>,
}

impl SharedEvents {
    fn insert(&self, address: u64, event: Event) {
        self.map
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(address, event);
    }

    fn remove(&self, address: u64) {
        self.map
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&address);
    }

    fn get(&self, address: u64) -> Result<Event, BootFault> {
        self.map
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&address)
            .cloned()
            .ok_or_else(|| fault(("invalid NVN event", address)))
    }

    pub(super) fn note_device_signal(&self, address: u64, value: Option<u32>) {
        self.device_events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(address, DeviceEvent::Open(value));
        self.pending_open_signals.fetch_add(1, Ordering::Release);
    }

    pub(super) fn promote_open_signals(&self, receipt: Option<&nvn::Submission>) {
        self.pending_open_signals.store(0, Ordering::Release);
        let mut events = self.device_events.lock().unwrap_or_else(|e| e.into_inner());
        events.retain(|&address, entry| match entry {
            DeviceEvent::Open(value) => {
                if let Some(sub) = receipt {
                    if platform::frame_trace::queue_detail() {
                        platform::frame_trace::event(
                            "nvn_event_submit",
                            format_args!("address={address} value={value:?} batch={}", sub.value()),
                        );
                    }
                    *entry = DeviceEvent::InFlight {
                        value: *value,
                        receipt: sub.clone(),
                    };
                    true
                } else {
                    false
                }
            }
            DeviceEvent::InFlight { receipt: sub, .. } => !sub.is_known_complete(),
        });
    }

    pub(super) fn clear_device_event(&self, address: u64) {
        self.device_events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&address);
    }

    pub(super) fn has_device_event(&self, address: u64) -> bool {
        self.device_events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&address)
    }

    pub(super) fn observe_device_event(
        &self,
        address: u64,
    ) -> Result<Option<DeviceEvent>, BootFault> {
        let mut events = self.device_events.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = events.get(&address).cloned() else {
            return Ok(None);
        };
        match entry {
            DeviceEvent::Open(_) => Ok(Some(entry)),
            DeviceEvent::InFlight { ref receipt, .. } => {
                if receipt.completed().map_err(fault)? {
                    events.remove(&address);
                    Ok(None)
                } else {
                    Ok(Some(entry))
                }
            }
        }
    }

    #[inline]
    pub(super) fn has_open_signal_for(&self, address: u64) -> bool {
        if self.pending_open_signals.load(Ordering::Acquire) == 0 {
            return false;
        }
        matches!(
            self.device_events
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&address),
            Some(DeviceEvent::Open(_))
        )
    }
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
    },
}

impl Action {
    pub(super) fn decode_shared(
        events: &SharedEvents,
        call: &Call<'_>,
        name: &str,
    ) -> Result<Self, BootFault> {
        let x = call.cpu.x;
        let event = events.get(x[1])?;
        Self::from_word(event.word, x, name)
    }

    fn from_word(word: EventWord, x: [u64; 32], name: &str) -> Result<Self, BootFault> {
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
            Ok(Self::Signal {
                word,
                add: mode(x[2])?,
                value: x[5] as u32,
            })
        }
    }

    pub(super) fn check_wait(
        &self,
        events: &SharedEvents,
        space: &SharedSpace,
    ) -> Result<WaitCheck, BootFault> {
        let Self::Wait { word, wrap, value } = self else {
            unreachable!("event signal checked as wait");
        };
        word.check_live()?;
        match events.observe_device_event(word.address())? {
            Some(DeviceEvent::Open(Some(cur)))
            | Some(DeviceEvent::InFlight {
                value: Some(cur), ..
            }) => Ok(if matches_wait(cur, *value, *wrap) {
                WaitCheck::Ready
            } else {
                WaitCheck::Blocked
            }),
            Some(DeviceEvent::Open(None)) => Ok(WaitCheck::FlushAndWait),
            Some(DeviceEvent::InFlight {
                value: None,
                receipt,
            }) => Ok(WaitCheck::WaitHost(receipt)),
            None => {
                let current = load_u32(space, word.address())?;
                Ok(if matches_wait(current, *value, *wrap) {
                    WaitCheck::Ready
                } else {
                    WaitCheck::Blocked
                })
            }
        }
    }
}

#[inline]
pub(super) fn matches_wait(current: u32, expected: u32, wrap: bool) -> bool {
    if wrap {
        current.wrapping_sub(expected) as i32 >= 0
    } else {
        current == expected
    }
}

fn trace_cpu_event(edge: &'static str, object: u64, address: u64, value: u32, lr: u64) {
    if !platform::frame_trace::queue_detail() {
        return;
    }
    // Preserve the first zero and the successful read, not every spin.
    thread_local! {
        static POLLING: std::cell::Cell<Option<(u64,u64,u64)>> = const { std::cell::Cell::new(None) };
    }
    let poll = (edge == "read" && value == 0).then_some((object, address, lr));
    if POLLING.replace(poll) == poll && poll.is_some() {
        return;
    }
    platform::frame_trace::event(
        "nvn_cpu_event",
        format_args!("edge={edge} object={object} address={address} value={value} lr={lr:#x}"),
    );
}

fn load_u32(space: &SharedSpace, address: u64) -> Result<u32, BootFault> {
    let guard = space
        .lock()
        .map_err(|_| BootFault::Poisoned { what: "memory" })?;
    guard
        .atomic_load_u32(GuestAddr::new(address))
        .map_err(|detail| BootFault::Memory { detail })
}

fn mode(raw: u64) -> Result<bool, BootFault> {
    match raw {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(fault(("invalid NVN event mode", raw))),
    }
}

pub(super) fn invoke(
    guest: &mut GuestDevice,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    let x = call.cpu.x;
    let space = active::with_rest(|rest| rest.space.clone());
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
            if guest.commands.events.contains_key(&x[0]) {
                return Err(fault(("NVN event already initialized", x[0])));
            }
            let [pool, offset] = storage(call, x[1])?;
            let word = if pool != 0 && offset <= i64::MAX as u64 {
                guest.resources.event_word(&guest.device, pool, offset)?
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
            let event = Event { pool, offset, word };
            guest.commands.shared_events.insert(x[0], event.clone());
            guest.commands.events.insert(x[0], event);
            call.cpu.x[0] = 1;
        }
        "nvnEventFinalize" => {
            guest
                .commands
                .events
                .get(&x[0])
                .ok_or_else(|| fault(("invalid NVN event", x[0])))?;
            call.write(x[0], &[0; 4])?;
            guest.commands.shared_events.remove(x[0]);
            guest.commands.events.remove(&x[0]);
        }
        "nvnEventGetMemoryPool" => {
            let event = guest
                .commands
                .events
                .get(&x[0])
                .ok_or_else(|| fault(("invalid NVN event", x[0])))?;
            call.cpu.x[0] = event.pool;
        }
        "nvnEventGetMemoryOffset" => {
            let event = guest
                .commands
                .events
                .get(&x[0])
                .ok_or_else(|| fault(("invalid NVN event", x[0])))?;
            call.cpu.x[0] = event.offset;
        }
        "nvnEventGetValue" => {
            let word = guest
                .commands
                .events
                .get(&x[0])
                .ok_or_else(|| fault(("invalid NVN event", x[0])))?
                .word
                .clone();
            word.check_live()?;
            if guest
                .commands
                .shared_events
                .has_open_signal_for(word.address())
            {
                guest.commands.flush_open_batch(&mut guest.device)?;
            }
            let value = load_u32(&space, word.address())?;
            trace_cpu_event("read", x[0], word.address(), value, x[30]);
            call.cpu.x[0] = u64::from(value);
        }
        "nvnEventSignal" => {
            let word = guest
                .commands
                .events
                .get(&x[0])
                .ok_or_else(|| fault(("invalid NVN event", x[0])))?
                .word
                .clone();
            let add_mode = mode(x[1])?;
            let value = x[2] as u32;
            match guest
                .commands
                .shared_events
                .observe_device_event(word.address())?
            {
                Some(DeviceEvent::Open(_)) => {
                    let receipt = guest.commands.flush_open_batch(&mut guest.device)?;
                    if let Some(sub) = receipt {
                        sub.wait_timeout(u64::MAX).map_err(fault)?;
                    }
                }
                Some(DeviceEvent::InFlight { receipt, .. }) => {
                    receipt.wait_timeout(u64::MAX).map_err(fault)?;
                }
                None => {}
            }
            guest
                .commands
                .shared_events
                .clear_device_event(word.address());
            word.signal(&space, add_mode, value)?;
            trace_cpu_event(
                if add_mode { "add" } else { "write" },
                x[0],
                word.address(),
                value,
                x[30],
            );
            guest.commands.wake.notify();
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// Lock-free fast path for `nvnEvent*` calls that do not require `owners.gpu`.
/// Returns `Ok(true)` if fully handled, `Ok(false)` to fall back to `owners.gpu`.
pub(in crate::graphics) fn try_fast_event(
    events: &SharedEvents,
    wake: &crate::native_threads::Wake,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    let x = call.cpu.x;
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
        "nvnEventGetMemoryPool" => call.cpu.x[0] = events.get(x[0])?.pool,
        "nvnEventGetMemoryOffset" => call.cpu.x[0] = events.get(x[0])?.offset,
        "nvnEventGetValue" => {
            let word = events.get(x[0])?.word;
            if events.has_open_signal_for(word.address()) {
                return Ok(false);
            }
            word.check_live()?;
            let address = word.address();
            let value =
                active::with_space(|memory| memory.atomic_load_u32(GuestAddr::new(address)))
                    .map_err(|detail| BootFault::Memory { detail })?;
            trace_cpu_event("read", x[0], address, value, x[30]);
            call.cpu.x[0] = u64::from(value);
        }
        "nvnEventSignal" => {
            let add_mode = mode(x[1])?;
            let value = x[2] as u32;
            let word = events.get(x[0])?.word;
            if events.has_device_event(word.address()) {
                return Ok(false);
            }
            let space = active::with_rest(|rest| rest.space.clone());
            word.signal(&space, add_mode, value)?;
            trace_cpu_event(
                if add_mode { "add" } else { "write" },
                x[0],
                word.address(),
                value,
                x[30],
            );
            wake.notify();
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
