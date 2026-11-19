//! CPU values and admitted command operands share their owning implementation
//! with Runtime without borrowing renderer/frontend admission.
use super::{Error, memory::CpuMemory};
use std::sync::{Arc, Mutex, RwLock};

pub(super) type CounterClock = (fn() -> u64, u64);

/// CPU-only ABI access uses the device clock without taking the frontend lock.
#[derive(Clone)]
pub struct CpuApi {
    memory: Arc<Mutex<::memory::AddressSpace>>,
    clock: Arc<RwLock<Option<CounterClock>>>,
    commands: super::command_store::CommandStore,
}

impl CpuApi {
    pub(super) fn new(
        memory: Arc<Mutex<::memory::AddressSpace>>,
        commands: super::command_store::CommandStore,
    ) -> Self {
        Self {
            memory,
            clock: Default::default(),
            commands,
        }
    }

    pub(super) fn set_clock(&self, counter: fn() -> u64, frequency: u64) -> Result<(), Error> {
        if frequency == 0 {
            return Err(Error::Argument);
        }
        *self.clock.write().map_err(|_| clock_poisoned())? = Some((counter, frequency));
        Ok(())
    }

    pub(super) fn counter_clock(&self) -> Result<CounterClock, Error> {
        self.clock
            .read()
            .map_err(|_| clock_poisoned())?
            .ok_or_else(|| Error::Unsupported("NVN guest counter clock is not installed".into()))
    }

    /// Consume only a proven exact canonical operand. A real overlapping owner
    /// leaves the caller on its ordinary admitted CPU-read path.
    pub fn try_counter_timestamp(
        &self,
        reservations: &super::CpuAccessReservations,
        address: u64,
    ) -> Result<Option<u64>, Error> {
        let (_, frequency) = self.counter_clock()?;
        reservations
            .try_read_counter_data(address)
            .map(|bytes| bytes.map(|bytes| counter_ns(super::memory::u64_at(&bytes, 8), frequency)))
    }

    /// The caller retains `cpu_operand_ranges` admission through this operation.
    /// CPU dispatch itself establishes neither visibility nor GPU completion.
    pub fn invoke(&self, route: super::Route, name: &str, cpu: &mut cpu::Cpu) -> Result<(), Error> {
        let _trace = platform::frame_trace::Span::begin(
            "nvn_cpu_api",
            format_args!(
                "operation={name} object={:#x} memory_mutex_BASE={:p}",
                cpu.x[0],
                Arc::as_ptr(&self.memory)
            ),
        );
        if route == super::Route::CpuRecord {
            return self
                .record(name, cpu)?
                .then_some(())
                .ok_or_else(|| Error::Unsupported(name.into()));
        }
        if invoke_handle(name, cpu)? {
            return Ok(());
        }
        if matches!(
            name,
            "nvnDeviceGetCurrentTimestampInNanoseconds" | "nvnDeviceGetTimestampInNanoseconds"
        ) {
            let (counter, frequency) = self.counter_clock()?;
            let ticks = if name == "nvnDeviceGetCurrentTimestampInNanoseconds" {
                counter()
            } else {
                // Admission retains the original NVNcounterData CPU operand.
                super::memory::u64_at(&CpuMemory(&self.memory).read(cpu.x[1], 16)?, 8)
            };
            cpu.x[0] = counter_ns(ticks, frequency);
            return Ok(());
        }
        invoke_cpu(&self.memory, name, cpu)?
            .then_some(())
            .ok_or_else(|| Error::Unsupported(name.into()))
    }

    /// If a typed record reads clean bytes on a page guarded for a disjoint
    /// producer, take a checked canonical copy without publishing that page.
    /// Misses retain the identical original reservation for normal admission.
    pub fn try_record_canonical(
        &self,
        call: &RecordCall,
        access: super::CpuAccess,
    ) -> Result<Option<super::CpuAccess>, Error> {
        let plan = call.plan;
        let name = call.name;
        let Some((address, size)) = plan.source.filter(|&(_, size)| (1..=4096).contains(&size))
        else {
            return Ok(Some(access));
        };
        let result = access.try_read_operand(address, size as u64, || {
            super::record_memory::capture_from(&self.commands, name, &call.x, plan, |_| {
                CpuMemory(&self.memory).try_canonical_read(address, size)
            })
        });
        if matches!(result, Ok(None | Some(false))) {
            return Ok(Some(access));
        }
        drop(access.recording_read());
        result?;
        platform::frame_trace::event(
            "cpu_visibility_avoided",
            format_args!("operation={name} address={address:#x} bytes={size}"),
        );
        Ok(None)
    }

    /// Consume an admitted operand through the typed read-only recorder.
    /// Recording captures bytes but publishes no new CPU value. Submission,
    /// event release and mapped flush still start fresh source observations.
    pub fn record_admitted(
        &self,
        call: &RecordCall,
        access: super::CpuAccess,
    ) -> Result<(), Error> {
        let plan = call.plan;
        let name = call.name;
        access.recording_read().run(|| {
            super::record_memory::capture(
                &self.commands,
                &CpuMemory(&self.memory),
                name,
                &call.x,
                plan,
            )
        })??;
        Ok(())
    }

    /// Register-only bodies use the same command owner as pointer captures.
    pub(super) fn record(&self, name: &str, cpu: &cpu::Cpu) -> Result<bool, Error> {
        if !name.starts_with("nvnCommandBuffer") {
            return Ok(false);
        }
        use super::record_immediate::Decoded;
        let decoded = match super::record_immediate::decode(name, &cpu.x)? {
            Some(decoded) => decoded,
            None => match super::record_float::decode(name, cpu)? {
                Some(body) => Decoded::Body(body),
                None => return Ok(false),
            },
        };
        // Zero-instance draws have always been ignored before object validation.
        let Decoded::Body(body) = decoded else {
            return Ok(true);
        };
        self.commands.with(cpu.x[0], |command| {
            if !command.is_recording() {
                return Err(Error::Recording(crate::RecordError::NotRecording));
            }
            command.emit(body);
            Ok(true)
        })
    }
}

pub(super) fn invoke_handle(name: &str, cpu: &mut cpu::Cpu) -> Result<bool, Error> {
    match name {
        "nvnDeviceGetSeparateTextureHandle" => cpu.x[0] = (cpu.x[1] as i32 as i64) as u64,
        "nvnDeviceGetSeparateSamplerHandle" => cpu.x[0] = ((cpu.x[1] as i32 as i64) as u64) << 20,
        "nvnDeviceGetTextureHandle" => {
            if cpu.x[1] >= 1 << 20 || cpu.x[2] >= 1 << 12 {
                return Err(Error::Argument);
            }
            cpu.x[0] = cpu.x[1] | cpu.x[2] << 20;
        }
        "nvnDeviceGetImageHandle" | "nvnDeviceGetTexelFetchHandle" => {
            if cpu.x[1] >= 1 << 20 {
                return Err(Error::Argument);
            }
            cpu.x[0] = cpu.x[1];
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn counter_ns(ticks: u64, frequency: u64) -> u64 {
    u64::try_from(u128::from(ticks) * 1_000_000_000 / u128::from(frequency)).unwrap_or(u64::MAX)
}

fn clock_poisoned() -> Error {
    Error::Unsupported("NVN guest counter clock lock poisoned".into())
}

/// Direct CPU operands shared by host admission and dispatch outside frontend
/// State. These are validated ABI spans, not pointer guesses from registers.
pub struct RecordCall<'a> {
    name: &'a str,
    x: [u64; 32],
    plan: super::record_operands::Plan,
}
impl<'a> RecordCall<'a> {
    pub fn decode(name: &'a str, cpu: &cpu::Cpu) -> Result<Option<Self>, Error> {
        Ok(
            super::record_operands::prepare(name, &cpu.x)?.map(|plan| Self {
                name,
                x: cpu.x,
                plan,
            }),
        )
    }
    pub fn range(&self) -> Option<(u64, u64)> {
        self.plan
            .source
            .filter(|&(address, size)| size != 0 && address.checked_add(size as u64).is_some())
            .map(|(a, n)| (a, n as u64))
    }
    pub fn record(&self, api: &CpuApi) -> Result<(), Error> {
        super::record_memory::capture(
            &api.commands,
            &CpuMemory(&api.memory),
            self.name,
            &self.x,
            self.plan,
        )
    }
}
pub fn cpu_value_ranges(name: &str, cpu: &cpu::Cpu) -> Vec<(u64, u64)> {
    if let Some((offset, size)) = super::virtual_pool::cpu_operand(name) {
        // Overflow is rejected by the shared implementation before any access.
        return cpu.x[0]
            .checked_add(offset)
            .map_or_else(Vec::new, |address| vec![(address, size)]);
    }
    match cpu_value_operand(name) {
        Some((register, size)) => vec![(cpu.x[register], size)],
        None if name == "nvnDeviceGetTimestampInNanoseconds" => vec![(cpu.x[1], 16)],
        None => Vec::new(),
    }
}

fn cpu_value_operand(name: &str) -> Option<(usize, u64)> {
    if name.starts_with("nvnTextureViewSet") {
        Some((0, 16))
    } else if [
        "nvnBlendStateSet",
        "nvnDepthStencilStateSet",
        "nvnVertexStreamStateSet",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
    {
        Some((0, 8))
    } else if [
        "nvnColorStateSet",
        "nvnChannelMaskStateSet",
        "nvnPolygonStateSet",
        "nvnVertexAttribStateSet",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
    {
        Some((0, 4))
    } else if name == "nvnDeviceGetInteger" {
        Some((2, 4))
    } else {
        None
    }
}

/// Execute only CPU-local metadata operations. `false` leaves every other API
/// with its normal resource, recording, ordering and callback owner.
fn invoke_cpu(
    memory: &Mutex<::memory::AddressSpace>,
    name: &str,
    cpu: &mut cpu::Cpu,
) -> Result<bool, Error> {
    let memory = CpuMemory(memory);
    if super::virtual_pool::invoke_cpu(&memory, name, cpu)? {
        return Ok(true);
    }
    if cpu_value_operand(name).is_none() {
        return Ok(false);
    }
    if name.starts_with("nvnTextureViewSet") {
        super::texture_view::set_view(&memory, name, cpu)?;
    } else if name == "nvnDeviceGetInteger" {
        super::device::get_integer(&memory, cpu)?;
    } else {
        super::state::set_state(&memory, name, cpu)?;
    }
    Ok(true)
}
