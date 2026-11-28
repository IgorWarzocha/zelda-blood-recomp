//! The guest demuxes AV1; libavcodec owns decoding and completed pictures.

use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use audio::codec::Registry;
use kernel::EventId;
use memory::GuestAddr;
use player::MovieState;

use crate::{active, fault::BootFault};

/// Guest playback lifetime, separate from decoder allocation and picture arrival.
pub(super) struct Movie {
    source: u64,
    retained_eos: Vec<u32>,
    phase: Option<MovieState>,
    announced: bool,
    draining: bool,
}

impl Movie {
    pub(super) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let source = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("movie incarnation exhausted");
        Self {
            source,
            retained_eos: Vec::new(),
            phase: None,
            announced: false,
            draining: false,
        }
    }

    pub(super) fn source(&self) -> u64 {
        self.source
    }

    pub(super) fn transition(&mut self, phase: MovieState) {
        if self.phase == Some(phase) {
            return;
        }
        self.phase = Some(phase);
        eprintln!(
            "video: movie lifecycle source={} state={phase:?}",
            self.source
        );
        // An allocated but never-started decoder must not hide another movie.
        if matches!(phase, MovieState::Active | MovieState::Draining) {
            self.announced = true;
        }
        if self.announced {
            player::movie_state(self.source, phase);
        }
    }

    pub(super) fn start(&mut self) {
        self.transition(if self.draining {
            MovieState::Draining
        } else {
            MovieState::Active
        });
    }

    pub(super) fn submitted(&mut self, end: bool) {
        self.draining |= end;
        self.start();
    }

    pub(super) fn reset(&mut self, retained_eos: Vec<u32>) {
        self.transition(MovieState::Stopped);
        *self = Self::new();
        self.retained_eos = retained_eos;
    }

    pub(super) fn released(&mut self, sequence: u32, terminal: bool) {
        // Input EOS is not completion: retain active/draining status until
        // the guest releases the real terminal output or stops/closes playback.
        // Flush preserves completed outputs, including old terminal pictures.
        // Their later release cannot end the next stream using this decoder.
        if terminal && self.draining && !self.retained_eos.contains(&sequence) {
            self.draining = false;
            self.transition(MovieState::Ended);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Functions {
    pub create: u64,
    pub writable: u64,
    pub clear: u64,
    pub try_wait: u64,
    pub holder: u64,
}

pub(super) struct Binding {
    pub address: u64,
    pub event: Option<EventId>,
}

pub(super) struct State {
    pub decoders: Registry,
    pub functions: Option<Functions>,
    pub events: HashMap<u64, Binding>,
    pub waiters: HashMap<u32, Vec<u64>>,
    pub pools: HashSet<u64>,
    pub initialized: bool,
    pub audit: Option<super::video_audit::Shared>,
    pub pictures: HashMap<u64, Arc<Mutex<super::video_progress::Pictures>>>,
    pub movies: HashMap<u64, Movie>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            decoders: Registry::new(),
            functions: None,
            events: HashMap::new(),
            waiters: HashMap::new(),
            pools: HashSet::new(),
            initialized: false,
            audit: None,
            pictures: Default::default(),
            movies: Default::default(),
        }
    }
}

impl State {
    pub(super) fn movie_mut(&mut self, key: u64) -> Result<&mut Movie, BootFault> {
        self.movies
            .get_mut(&key)
            .ok_or_else(|| fault("codec: missing movie lifecycle"))
    }

    pub(super) fn with_symbols(symbols: &rt_module::SymbolTable) -> Result<Self, BootFault> {
        let get = |name| {
            symbols
                .get(name)
                .map(|address| address.get())
                .ok_or(BootFault::NoSymbol { name })
        };
        Ok(Self {
            audit: super::video_audit::Audit::from_env()?.map(|audit| Arc::new(Mutex::new(audit))),
            functions: Some(Functions {
                create: get(
                    "_ZN2nn2os17CreateSystemEventEPNS0_15SystemEventTypeENS0_14EventClearModeEb",
                )?,
                writable: get(
                    "_ZN2nn2os30GetWritableHandleOfSystemEventEPKNS0_15SystemEventTypeE",
                )?,
                clear: get("_ZN2nn2os16ClearSystemEventEPNS0_15SystemEventTypeE")?,
                try_wait: get("_ZN2nn2os18TryWaitSystemEventEPNS0_15SystemEventTypeE")?,
                holder: get(
                    "_ZN2nn2os25InitializeMultiWaitHolderEPNS0_19MultiWaitHolderTypeEPNS0_15SystemEventTypeE",
                )?,
            }),
            ..Self::default()
        })
    }
}

pub(super) fn shared() -> Result<Arc<Mutex<State>>, BootFault> {
    let media = active::with_rest(|rest| rest.media.clone());
    let media = media.lock().map_err(|_| fault("media lock poisoned"))?;
    Ok(media.video.clone())
}

pub(super) fn state<T>(
    body: impl FnOnce(&mut State) -> Result<T, BootFault>,
) -> Result<T, BootFault> {
    let state = shared()?;
    let mut state = state
        .lock()
        .map_err(|_| fault("video decoder lock poisoned"))?;
    body(&mut state)
}

pub(super) fn read(address: u64, size: usize, cpu: &mut cpu::Cpu) -> Result<Vec<u8>, BootFault> {
    crate::graphics::admit_cpu_ranges(cpu, &[(address, size as u64)])?;
    active::with_space(|space| {
        if !space.readable(GuestAddr::new(address), size as u64) {
            return Err(memory::Error::Unreadable {
                addr: address,
                size: size as u64,
            });
        }
        let mut bytes = vec![0; size];
        space.read(GuestAddr::new(address), &mut bytes)?;
        Ok(bytes)
    })
    .map_err(|detail| BootFault::Memory { detail })
}

pub(super) fn write(address: u64, bytes: &[u8], cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
    crate::graphics::admit_cpu_write_ranges(cpu, &[(address, bytes.len() as u64)])?;
    store(address, bytes)
}

// The NV12 output owner admits its exact clipped stores before serializing a delivery.
pub(super) fn store(address: u64, bytes: &[u8]) -> Result<(), BootFault> {
    active::with_space(|space| space.write(GuestAddr::new(address), bytes))
        .map_err(|detail| BootFault::Memory { detail })
}

pub(super) fn arg(cpu: &mut cpu::Cpu, index: usize) -> Result<u64, BootFault> {
    if index < 8 {
        return Ok(cpu.x[index]);
    }
    let address = cpu
        .sp
        .checked_add(((index - 8) * 8) as u64)
        .ok_or_else(|| fault("codec argument stack overflow"))?;
    Ok(u64::from_le_bytes(
        read(address, 8, cpu)?.try_into().unwrap(),
    ))
}

pub(super) fn run(cpu: *mut cpu::Cpu, body: impl FnOnce(&mut cpu::Cpu) -> Result<u64, BootFault>) {
    // SAFETY: native dispatch lends its live register file exclusively to this wrapper.
    let Some(cpu) = (unsafe { cpu.as_mut() }) else {
        return;
    };
    if active::with_rest(|rest| rest.error.is_some()) {
        return;
    }
    match body(cpu) {
        Ok(result) => cpu.x[0] = result,
        Err(error) => active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(error);
            }
        }),
    }
}

pub(super) fn blocking<T>(
    cpu: &mut cpu::Cpu,
    body: impl FnOnce() -> Result<T, BootFault>,
) -> Result<T, BootFault> {
    let thread = active::with_rest(|rest| rest.thread);
    let away = active::with_kernel(|kernel| {
        kernel
            .core_away(thread)
            .map_err(|detail| BootFault::Kernel { pc: cpu.pc, detail })
    })?;
    let result = body();
    if away {
        active::with_kernel(|kernel| {
            kernel
                .core_back(thread)
                .map_err(|detail| BootFault::Kernel { pc: cpu.pc, detail })
        })?;
        let workers = active::with_rest(|rest| rest.workers.clone());
        workers.checkpoint(cpu)?;
    }
    result
}

pub(super) fn fault(detail: impl ToString) -> BootFault {
    BootFault::Media {
        detail: detail.to_string(),
    }
}

pub(super) fn result(value: Result<(), audio::Error>) -> Result<u64, BootFault> {
    match value {
        Ok(()) => Ok(0),
        Err(audio::Error::NotReady) => Ok(u64::from(audio::codec::NOT_READY)),
        Err(error) => Err(fault(error)),
    }
}
