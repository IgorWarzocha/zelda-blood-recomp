use super::{mem, run, run_with_cpu, state};
use crate::fault::BootFault;
use ipc::system::{
    CalendarInfo, CalendarTime, ClockSnapshot, SteadyClockTimePoint, SystemClockContext,
    TIME_INVALID, Time,
};

fn unix_ns() -> Result<u64, BootFault> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| BootFault::Ipc {
            detail: ipc::Error::Fatal("time: host clock before POSIX epoch"),
        })?;
    u64::try_from(elapsed.as_nanos()).map_err(|_| BootFault::Ipc {
        detail: ipc::Error::Fatal("time: host clock out of range"),
    })
}
fn steady_ns() -> u64 {
    ((u128::from(crate::ticks::now()) * 1_000_000_000) / u128::from(crate::ticks::HZ)) as u64
}

pub(super) extern "C" fn initialize(cpu: *mut cpu::Cpu) {
    run(cpu, false, |_| {
        state(|s| s.time.initialize().map(|r| r.0.into()))
    });
}
pub(super) extern "C" fn finalize(cpu: *mut cpu::Cpu) {
    run(cpu, false, |_| state(|s| Ok(s.time.finalize().0.into())));
}
pub(super) extern "C" fn ready(cpu: *mut cpu::Cpu) {
    run(cpu, false, |_| state(|s| Ok(s.time.is_initialized())));
}
pub(super) extern "C" fn current(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        if a[0] == 0 {
            return Ok(TIME_INVALID.0.into());
        }
        mem::write(
            cpu,
            a[0],
            &((unix_ns()? / 1_000_000_000) as i64).to_le_bytes(),
        )?;
        Ok(0)
    });
}
pub(super) extern "C" fn steady(cpu: *mut cpu::Cpu) {
    run(cpu, false, |_| {
        state(|s| s.time.source_id())?;
        Ok(steady_ns() / 1_000_000_000)
    });
}
fn timespec(cpu: &mut cpu::Cpu, addr: u64, ns: u64) -> Result<u64, BootFault> {
    if addr == 0 {
        return Ok(TIME_INVALID.0.into());
    }
    let mut value = [0i64; 2];
    Time::timespec(Some(&mut value), ns);
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&value[0].to_le_bytes());
    bytes[8..].copy_from_slice(&value[1].to_le_bytes());
    mem::write(cpu, addr, &bytes)?;
    Ok(0)
}
pub(super) extern "C" fn steady_timespec(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| timespec(cpu, a[0], steady_ns()));
}
pub(super) extern "C" fn system_timespec(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| timespec(cpu, a[0], unix_ns()?));
}
pub(super) extern "C" fn to_calendar(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        if a[0] == 0 || a[2] == 0 {
            return Ok(TIME_INVALID.0.into());
        }
        let posix = i64::from_le_bytes(mem::read(cpu, a[2])?);
        let Some(local) = ipc::system::local_calendar(posix) else {
            return Ok(TIME_INVALID.0.into());
        };
        mem::writable(a[0], 8)?;
        if a[1] != 0 {
            mem::writable(a[1], 24)?;
        }
        mem::write(cpu, a[0], &calendar_bytes(local.calendar))?;
        if a[1] != 0 {
            mem::write(cpu, a[1], &info_bytes(local.info))?;
        }
        Ok(0)
    });
}
pub(super) extern "C" fn to_calendar_utc(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        let posix = if a[0] == 0 {
            None
        } else {
            Some(i64::from_le_bytes(mem::read(cpu, a[0])?))
        };
        Ok(Time::to_calendar_utc(posix))
    });
}
pub(super) extern "C" fn to_posix_utc(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        let calendar = if a[0] == 0 {
            None
        } else {
            Some(calendar(&mem::read::<8>(cpu, a[0])?))
        };
        state(|_| Time::to_posix_utc(calendar).map(|v| v as u64))
    });
}
pub(super) extern "C" fn snapshot_init(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, true, |cpu, a| {
        if a[0] != 0 {
            mem::write(cpu, a[0], &[0; 0xd0])?;
        }
        Ok(0)
    });
}
pub(super) extern "C" fn snapshot_create(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        if a[0] == 0 {
            return Ok(TIME_INVALID.0.into());
        }
        let unix = (unix_ns()? / 1_000_000_000) as i64;
        let source = state(|s| s.time.source_id())?;
        let local = ipc::system::local_calendar(unix).ok_or(BootFault::Ipc {
            detail: ipc::Error::Fatal("time: host clock out of local calendar range"),
        })?;
        let west = -i64::from(local.info.utc_offset) + if local.info.dst != 0 { 3600 } else { 0 };
        let snapshot = ipc::system::snapshot_from_parts(
            unix,
            (steady_ns() / 1_000_000_000) as i64,
            source,
            west,
            local,
        );
        mem::write(cpu, a[0], &snapshot_bytes(snapshot))?;
        Ok(0)
    });
}
pub(super) extern "C" fn span_between(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        if a[0] == 0 || a[1] == 0 || a[2] == 0 {
            return Ok(TIME_INVALID.0.into());
        }
        let earlier = snapshot(mem::read(cpu, a[1])?);
        let later = snapshot(mem::read(cpu, a[2])?);
        let mut span = 0;
        let result = Time::span_between(Some(&mut span), Some(&earlier), Some(&later));
        if result == ipc::ResultCode::OK {
            mem::write(cpu, a[0], &span.to_le_bytes())?;
        }
        Ok(result.0.into())
    });
}
pub(super) extern "C" fn user_difference(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        let earlier = if a[0] == 0 {
            None
        } else {
            Some(snapshot(mem::read(cpu, a[0])?))
        };
        let later = if a[1] == 0 {
            None
        } else {
            Some(snapshot(mem::read(cpu, a[1])?))
        };
        state(|_| Time::user_difference(earlier.as_ref(), later.as_ref()).map(|v| v as u64))
    });
}

// Explicit little-endian clock ABI serialization, with no struct/padding copies.

fn calendar(bytes: &[u8]) -> CalendarTime {
    CalendarTime {
        year: i16::from_le_bytes(bytes[..2].try_into().unwrap()),
        month: bytes[2] as i8,
        day: bytes[3] as i8,
        hour: bytes[4] as i8,
        minute: bytes[5] as i8,
        second: bytes[6] as i8,
        pad: bytes[7] as i8,
    }
}
fn calendar_bytes(value: CalendarTime) -> [u8; 8] {
    let year = value.year.to_le_bytes();
    [
        year[0],
        year[1],
        value.month as u8,
        value.day as u8,
        value.hour as u8,
        value.minute as u8,
        value.second as u8,
        value.pad as u8,
    ]
}
fn info_bytes(value: CalendarInfo) -> [u8; 24] {
    let mut bytes = [0; 24];
    bytes[..4].copy_from_slice(&value.day_of_week.to_le_bytes());
    bytes[4..8].copy_from_slice(&value.day_of_year.to_le_bytes());
    bytes[8..16].copy_from_slice(&value.name);
    bytes[16] = value.dst;
    bytes[20..24].copy_from_slice(&value.utc_offset.to_le_bytes());
    bytes
}
fn info(bytes: &[u8]) -> CalendarInfo {
    CalendarInfo {
        day_of_week: i32::from_le_bytes(bytes[..4].try_into().unwrap()),
        day_of_year: i32::from_le_bytes(bytes[4..8].try_into().unwrap()),
        name: bytes[8..16].try_into().unwrap(),
        dst: bytes[16],
        pad: [0; 3],
        utc_offset: i32::from_le_bytes(bytes[20..24].try_into().unwrap()),
    }
}
fn point(bytes: &[u8]) -> SteadyClockTimePoint {
    SteadyClockTimePoint {
        value: i64_at(bytes),
        source: bytes[8..24].try_into().unwrap(),
    }
}
fn context(bytes: &[u8]) -> SystemClockContext {
    SystemClockContext {
        offset: i64_at(bytes),
        point: point(&bytes[8..]),
    }
}
fn i64_at(bytes: &[u8]) -> i64 {
    i64::from_le_bytes(bytes[..8].try_into().unwrap())
}

fn snapshot(bytes: [u8; 0xd0]) -> ClockSnapshot {
    ClockSnapshot {
        user: context(&bytes[..32]),
        network: context(&bytes[32..64]),
        user_time: i64_at(&bytes[64..]),
        network_time: i64_at(&bytes[72..]),
        user_calendar: calendar(&bytes[80..88]),
        network_calendar: calendar(&bytes[88..96]),
        user_info: info(&bytes[96..120]),
        network_info: info(&bytes[120..144]),
        steady: point(&bytes[144..168]),
        location: bytes[168..204].try_into().unwrap(),
        automatic_correction: bytes[204],
        clock_type: bytes[205],
        pad: [0; 2],
    }
}
fn snapshot_bytes(value: ClockSnapshot) -> [u8; 0xd0] {
    let mut bytes = [0; 0xd0];
    for (at, ctx) in [(0, value.user), (32, value.network)] {
        bytes[at..at + 8].copy_from_slice(&ctx.offset.to_le_bytes());
        bytes[at + 8..at + 16].copy_from_slice(&ctx.point.value.to_le_bytes());
        bytes[at + 16..at + 32].copy_from_slice(&ctx.point.source);
    }
    bytes[64..72].copy_from_slice(&value.user_time.to_le_bytes());
    bytes[72..80].copy_from_slice(&value.network_time.to_le_bytes());
    bytes[80..88].copy_from_slice(&calendar_bytes(value.user_calendar));
    bytes[88..96].copy_from_slice(&calendar_bytes(value.network_calendar));
    bytes[96..120].copy_from_slice(&info_bytes(value.user_info));
    bytes[120..144].copy_from_slice(&info_bytes(value.network_info));
    bytes[144..152].copy_from_slice(&value.steady.value.to_le_bytes());
    bytes[152..168].copy_from_slice(&value.steady.source);
    bytes[168..204].copy_from_slice(&value.location);
    bytes[204] = value.automatic_correction;
    bytes[205] = value.clock_type;
    bytes
}
