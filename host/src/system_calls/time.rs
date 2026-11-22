use super::{clock_wire as wire, memory as mem, run, run_with_cpu, state};
use crate::fault::BootFault;
use ipc::system::{TIME_INVALID, Time};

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
        mem::write(cpu, a[0], &wire::calendar_bytes(local.calendar))?;
        if a[1] != 0 {
            mem::write(cpu, a[1], &wire::info_bytes(local.info))?;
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
            Some(wire::calendar(&mem::read::<8>(cpu, a[0])?))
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
        mem::write(cpu, a[0], &wire::snapshot_bytes(snapshot))?;
        Ok(0)
    });
}
pub(super) extern "C" fn span_between(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        if a[0] == 0 || a[1] == 0 || a[2] == 0 {
            return Ok(TIME_INVALID.0.into());
        }
        let earlier = wire::snapshot(mem::read(cpu, a[1])?);
        let later = wire::snapshot(mem::read(cpu, a[2])?);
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
            Some(wire::snapshot(mem::read(cpu, a[0])?))
        };
        let later = if a[1] == 0 {
            None
        } else {
            Some(wire::snapshot(mem::read(cpu, a[1])?))
        };
        state(|_| Time::user_difference(earlier.as_ref(), later.as_ref()).map(|v| v as u64))
    });
}
