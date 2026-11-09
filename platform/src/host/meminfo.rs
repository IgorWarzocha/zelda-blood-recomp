//! Physical memory, commit charge, and this process's resident pages.

use crate::Result;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MemoryLoad {
    pub used_mb: Option<f32>,
    pub total_mb: Option<f32>,
    pub process_mb: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CommitLoad {
    pub process_mb: Option<f64>,
    pub used_mb: Option<f64>,
    pub limit_mb: Option<f64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessMemory {
    pub resident: Option<u64>,
    pub private_bytes: Option<u64>,
}

pub fn memory_load() -> Result<MemoryLoad> {
    let mut load = MemoryLoad {
        used_mb: None,
        total_mb: None,
        process_mb: None,
    };
    if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
        let mut total = 0u64;
        let mut avail = 0u64;
        for line in text.lines() {
            if let Some(kb) = labeled(line, "MemTotal:") {
                total = kb;
            } else if let Some(kb) = labeled(line, "MemAvailable:") {
                avail = kb;
            }
        }
        if total != 0 {
            load.total_mb = Some((total >> 10) as f32);
            load.used_mb = Some(((total - avail) >> 10) as f32);
        }
    }
    if let Ok(text) = std::fs::read_to_string("/proc/self/statm") {
        if let Some(resident) = text
            .split_whitespace()
            .nth(1)
            .and_then(|field| field.parse::<u64>().ok())
        {
            let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
            load.process_mb = Some((resident * page >> 20) as f32);
        }
    }
    Ok(load)
}

pub fn commit_load() -> Result<CommitLoad> {
    let mut load = CommitLoad {
        process_mb: None,
        used_mb: None,
        limit_mb: None,
    };
    if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
        for line in text.lines() {
            if let Some(kb) = labeled(line, "CommitLimit:") {
                load.limit_mb = Some((kb >> 10) as f64);
            } else if let Some(kb) = labeled(line, "Committed_AS:") {
                load.used_mb = Some((kb >> 10) as f64);
            }
        }
    }
    if let Some(private) = process_memory()?.private_bytes {
        if private != 0 {
            load.process_mb = Some((private >> 20) as f64);
        }
    }
    Ok(load)
}

pub fn process_memory() -> Result<ProcessMemory> {
    let mut memory = ProcessMemory {
        resident: None,
        private_bytes: None,
    };
    let Ok(text) = std::fs::read_to_string("/proc/self/status") else {
        return Ok(memory);
    };
    for line in text.lines() {
        if let Some(kb) = labeled(line, "VmRSS:") {
            memory.resident = Some(kb << 10);
        } else if let Some(kb) = labeled(line, "RssAnon:") {
            memory.private_bytes = Some(kb << 10);
        }
    }
    Ok(memory)
}

fn labeled(line: &str, label: &str) -> Option<u64> {
    let rest = line.strip_prefix(label)?.trim_start();
    rest.split_whitespace().next()?.parse().ok()
}
