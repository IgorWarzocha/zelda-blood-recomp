//! Guest-owned NVN value structs and fixed ABI properties need no GPU runtime
//! lock. The same implementation serves both direct CPU and Runtime callers.
use super::{Error, memory::CpuMemory};
use std::sync::{Arc, Mutex, RwLock};

pub(super) type CounterClock = (fn() -> u64, u64);

/// CPU-only ABI access shares its installed counter clock with every runtime
/// facade, without acquiring the renderer/frontend admission lock.
#[derive(Clone)]
pub struct CpuApi {
    memory: Arc<Mutex<::memory::AddressSpace>>,
    clock: Arc<RwLock<Option<CounterClock>>>,
}

impl CpuApi {
    pub(super) fn new(memory: Arc<Mutex<::memory::AddressSpace>>) -> Self {
        Self {
            memory,
            clock: Default::default(),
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
    pub fn invoke(&self, name: &str, cpu: &mut cpu::Cpu) -> Result<bool, Error> {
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
            return Ok(true);
        }
        invoke_cpu(&self.memory, name, cpu)
    }
}

fn counter_ns(ticks: u64, frequency: u64) -> u64 {
    u64::try_from(u128::from(ticks) * 1_000_000_000 / u128::from(frequency)).unwrap_or(u64::MAX)
}

fn clock_poisoned() -> Error {
    Error::Unsupported("NVN guest counter clock lock poisoned".into())
}

/// Direct CPU-value operands, shared by host admission and the lock-free
/// dispatch class. These are ABI spans, not pointer guesses from registers.
pub fn cpu_operand_ranges(name: &str, cpu: &cpu::Cpu) -> Vec<(u64, u64)> {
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
