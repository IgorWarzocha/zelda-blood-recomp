use super::memory as mem;
use super::{account, run, run_with_cpu};
use ipc::system::ACCOUNT_INVALID;

pub(super) extern "C" fn initialize(cpu: *mut cpu::Cpu) {
    run(cpu, true, |_| {
        account(|account| Ok(account.uid()))?;
        Ok(0)
    });
}

pub(super) extern "C" fn open(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        mem::writable(a[0], 24)?;
        let Some(handle) = account(|account| account.open_preselected())? else {
            return Ok(0);
        };
        let mut bytes = [0; 24];
        bytes[..16].copy_from_slice(&handle.uid.to_bytes());
        bytes[16..].copy_from_slice(&handle.token.to_le_bytes());
        mem::write(cpu, a[0], &bytes)?;
        Ok(1)
    });
}

pub(super) extern "C" fn close(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, true, |cpu, a| {
        let handle = mem::user(cpu, a[0])?;
        account(|account| account.close(handle))?;
        Ok(0)
    });
}

pub(super) extern "C" fn user_id(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        if a[0] == 0 || a[1] == 0 {
            return Ok(ACCOUNT_INVALID.0.into());
        }
        mem::writable(a[0], 16)?;
        let handle = mem::user(cpu, a[1])?;
        match account(|account| Ok(account.user_id(handle)))? {
            Ok(uid) => {
                mem::write(cpu, a[0], &uid.to_bytes())?;
                Ok(0)
            }
            Err(result) => Ok(result.0.into()),
        }
    });
}

pub(super) extern "C" fn last_opened(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        mem::writable(a[0], 16)?;
        let uid = account(|account| Ok(account.last_opened()))?;
        mem::write(cpu, a[0], &uid.to_bytes())?;
        Ok(0)
    });
}

pub(super) extern "C" fn exists(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        if a[0] == 0 || a[1] == 0 {
            return Ok(ACCOUNT_INVALID.0.into());
        }
        mem::writable(a[0], 1)?;
        let uid = mem::uid(cpu, a[1])?;
        let exists = account(|account| Ok(account.exists(uid)))?;
        mem::write(cpu, a[0], &[u8::from(exists)])?;
        Ok(0)
    });
}

pub(super) extern "C" fn nickname(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        if a[0] == 0 || a[1] == 0 {
            return Ok(ACCOUNT_INVALID.0.into());
        }
        mem::writable(a[0], 33)?;
        let uid = mem::uid(cpu, a[1])?;
        match account(|account| Ok(account.nickname(uid)))? {
            Ok(name) => {
                mem::write(cpu, a[0], &name)?;
                Ok(0)
            }
            Err(result) => Ok(result.0.into()),
        }
    });
}
