//! CPU calls retain their admitted event word across observation and publication.
//! Recorded signals retain native words.
use super::{BootFault, Call, GuestDevice, add, fault};
use crate::{
    active,
    graphics::{
        guest_memory::{self, EventValue, EventWord, PagePublication},
        native_backend::lock_device,
    },
};
use memory::GuestAddr;
use platform::fast_hash::FastHashMap;
use std::sync::{Arc, Mutex, RwLock};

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
pub(in crate::graphics) struct SharedEvents(Arc<RwLock<FastHashMap<u64, Event>>>);

impl SharedEvents {
    fn insert(&self, address: u64, event: Event) {
        self.0
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(address, event);
    }

    fn remove(&self, address: u64) {
        self.0
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&address);
    }

    fn get(&self, address: u64) -> Result<Event, BootFault> {
        self.0
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&address)
            .cloned()
            .ok_or_else(|| fault(("invalid NVN event", address)))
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
        native: Arc<Mutex<Option<SignalProgram>>>,
    },
}

pub(super) struct SignalProgram {
    storage: nvn::PhysicalSlice,
    program: nvn::Program,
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
            // The original word is updated by a native queue operation. The
            // command owner retains its qualified program through every replay.
            Ok(Self::Signal {
                word,
                add: mode(x[2])?,
                value: x[5] as u32,
                native: Arc::new(Mutex::new(None)),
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
        let mut cached = native
            .lock()
            .map_err(|_| fault("poisoned NVN event programme"))?;
        if let Some(prior) = cached.as_ref()
            && prior.storage.mappings_current()
            && prior
                .storage
                .mapping_witnesses()
                .map(|row| row.identity())
                .eq(storage.mapping_witnesses().map(|row| row.identity()))
        {
            return Ok(prior.program.clone());
        }
        let program = device.event_signal(&storage, *add, *value).map_err(fault)?;
        *cached = Some(SignalProgram {
            storage,
            program: program.clone(),
        });
        Ok(program)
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

#[derive(Clone, Copy)]
enum CpuEvent {
    Get,
    Signal { add: bool, value: u32, object: u64 },
}

enum CpuStep {
    Done(Option<u64>),
    Wait(nvn::Submission),
    Publish(Option<PagePublication>),
}

impl CpuEvent {
    fn attempt(
        self,
        guest: &mut GuestDevice,
        space: &crate::map::SharedSpace,
        word: &EventWord,
    ) -> Result<CpuStep, BootFault> {
        word.check_live()?;
        match self {
            Self::Get => match guest.resources.observe_event(space, word, true)? {
                EventValue::Cpu(value) => return Ok(CpuStep::Done(Some(u64::from(value)))),
                EventValue::Device(value, receipt) => {
                    // The exact atomic and its original prefix fault verdict
                    // must complete. This lends a proved scalar to the SDK
                    // caller only; it does not publish or unguard guest RAM.
                    if !receipt.completed().map_err(fault)? {
                        return Ok(CpuStep::Wait(receipt));
                    }
                    platform::frame_trace::event(
                        "nvn_cpu_event_observed",
                        format_args!(
                            "word={} physical={} backing={} producer={} value={value}",
                            word.address(),
                            word.physical_address(),
                            word.backing_serial(),
                            receipt.value(),
                        ),
                    );
                    return Ok(CpuStep::Done(Some(u64::from(value))));
                }
                EventValue::Pending(receipt) => return Ok(CpuStep::Wait(receipt)),
                EventValue::Publish => {}
            },
            Self::Signal { add, value, object } => {
                if word.signal(space, add, value)?.is_some() {
                    guest.commands.wake.notify();
                    platform::frame_trace::event(
                        "nvn_cpu_signal",
                        format_args!(
                            "word={} value={value} mode={} object={object}",
                            word.address(),
                            u64::from(add),
                        ),
                    );
                    return Ok(CpuStep::Done(None));
                }
            }
        }
        let GuestDevice {
            resources, device, ..
        } = guest;
        Ok(CpuStep::Publish(resources.begin_cpu_range(
            device,
            space,
            word.address(),
            4,
        )?))
    }

    fn invoke(
        self,
        guest: &mut GuestDevice,
        call: &mut Call<'_>,
        space: &crate::map::SharedSpace,
        word: EventWord,
    ) -> Result<bool, BootFault> {
        let first = self.attempt(guest, space, &word)?;
        if let CpuStep::Done(value) = first {
            if let Some(value) = value {
                call.cpu.x[0] = value;
            }
            return Ok(true);
        }
        let owner = active::with_rest(|rest| rest.native_graphics.clone());
        let space = space.clone();
        call.defer_host(move || {
            let mut step = first;
            loop {
                match step {
                    CpuStep::Done(value) => return Ok(value),
                    CpuStep::Wait(receipt) => {
                        if !receipt.wait_timeout(u64::MAX).map_err(fault)? {
                            return Err(fault("NVN event producer did not complete"));
                        }
                    }
                    CpuStep::Publish(Some(work)) => {
                        let ready = work.finish()?;
                        let mut guest = lock_device(&owner)?;
                        // Never publish into a replacement event backing.
                        word.check_live()?;
                        guest.resources.commit_cpu_page(&space, ready)?;
                    }
                    CpuStep::Publish(None) => {}
                }
                // Requalify the original word after every released owner.
                // No SDK object lookup or repeated CPU ADD after success.
                let mut guest = lock_device(&owner)?;
                step = self.attempt(&mut guest, &space, &word)?;
            }
        })?;
        Ok(true)
    }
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
            // Initialization attaches to the current value; it does not clear.
            let event = Event { pool, offset, word };
            guest.commands.shared_events.insert(x[0], event.clone());
            guest.commands.events.insert(x[0], event);
            call.cpu.x[0] = 1;
        }
        "nvnEventFinalize" => {
            open()?;
            call.write(x[0], &[0; 4])?;
            guest.commands.shared_events.remove(x[0]);
            guest.commands.events.remove(&x[0]);
        }
        "nvnEventGetMemoryPool" => call.cpu.x[0] = open()?.pool,
        "nvnEventGetMemoryOffset" => call.cpu.x[0] = open()?.offset,
        "nvnEventGetValue" => {
            let word = open()?.word.clone();
            return CpuEvent::Get.invoke(guest, call, &space, word);
        }
        "nvnEventSignal" => {
            let word = open()?.word.clone();
            return CpuEvent::Signal {
                add: mode(x[1])?,
                value: x[2] as u32,
                object: x[0],
            }
            .invoke(guest, call, &space, word);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// Lock-free fast path for `nvnEvent*` calls that do not require `owners.gpu`.
/// Caller holds a `metadata` read lease so pool retirement cannot interleave.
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
            word.check_live()?;
            let address = word.address();
            let value = active::with_space(|memory| {
                if memory
                    .cpu_guard()
                    .is_some_and(|guard| guard.overlaps(address, 4))
                {
                    return Ok(None);
                }
                if word.is_direct_coherent()
                    && guest_memory::has_in_flight_direct_cpu_write(address, 4)
                {
                    return Ok(None);
                }
                memory.atomic_load_u32(GuestAddr::new(address)).map(Some)
            })
            .map_err(|detail| BootFault::Memory { detail })?;
            let Some(value) = value else {
                return Ok(false);
            };
            call.cpu.x[0] = u64::from(value);
        }
        "nvnEventSignal" => {
            let add_mode = mode(x[1])?;
            let value = x[2] as u32;
            let word = events.get(x[0])?.word;
            let space = active::with_rest(|rest| rest.space.clone());
            if word.signal(&space, add_mode, value)?.is_none() {
                return Ok(false);
            }
            wake.notify();
            platform::frame_trace::event(
                "nvn_cpu_signal",
                format_args!(
                    "word={} value={value} mode={} object={}",
                    word.address(),
                    u64::from(add_mode),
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
