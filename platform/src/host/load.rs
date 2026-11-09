//! CPU and GPU counters for the performance overlay. The first CPU sample has no delta.

use crate::{Result, os};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuLoad {
    pub total_pct: Option<f32>,
    pub process_pct: Option<f32>,
    pub temp_c: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuLoad {
    pub load_pct: Option<f32>,
    pub vram_used_mb: Option<f32>,
}

#[derive(Debug)]
pub struct Load {
    busy: u64,
    total: u64,
    proc_ns: u64,
    gpu: String,
    temp: String,
}

impl Load {
    /// `pci_bus` `None` means the bus is unknown and the busiest adapter is used.
    pub fn open(pci_bus: Option<u32>) -> Result<Self> {
        Ok(Self {
            busy: 0,
            total: 0,
            proc_ns: 0,
            gpu: find_gpu(pci_bus),
            temp: find_temp(),
        })
    }

    pub fn close(self) -> Result<()> {
        Ok(())
    }

    pub fn cpu(&mut self) -> Result<CpuLoad> {
        let mut load = CpuLoad {
            total_pct: None,
            process_pct: None,
            temp_c: None,
        };
        let now = super::clock::process_cpu_time()?.unwrap_or(0);
        if let Some(fields) = cpu_jiffies() {
            let idle = fields[3] + fields[4];
            let total: u64 = fields[..8].iter().sum();
            let busy = total - idle;
            if self.total != 0 && total > self.total {
                let dt = total - self.total;
                load.total_pct = Some(100.0 * (busy - self.busy) as f32 / dt as f32);
                let tick = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
                let dt_ns = dt as f64 * 1e9 / tick;
                load.process_pct = Some((100.0 * (now - self.proc_ns) as f64 / dt_ns) as f32);
            }
            self.busy = busy;
            self.total = total;
            self.proc_ns = now;
        }
        if let Some(milli) = os::read_u64_file(&self.temp) {
            load.temp_c = Some(milli as f32 / 1000.0);
        }
        Ok(load)
    }

    pub fn gpu(&self) -> Result<GpuLoad> {
        let mut load = GpuLoad {
            load_pct: None,
            vram_used_mb: None,
        };
        if self.gpu.is_empty() {
            return Ok(load);
        }
        if let Some(value) = os::read_u64_file(&format!("{}/gpu_busy_percent", self.gpu)) {
            load.load_pct = Some(value as f32);
        }
        if let Some(value) = os::read_u64_file(&format!("{}/mem_info_vram_used", self.gpu)) {
            load.vram_used_mb = Some((value >> 20) as f32);
        }
        Ok(load)
    }
}

fn cpu_jiffies() -> Option<[u64; 8]> {
    let text = std::fs::read_to_string("/proc/stat").ok()?;
    let mut fields = [0u64; 8];
    let mut count = 0;
    for word in text.lines().next()?.split_whitespace().skip(1) {
        if count == 8 {
            break;
        }
        fields[count] = word.parse().ok()?;
        count += 1;
    }
    (count == 8).then_some(fields)
}

fn find_temp() -> String {
    let Ok(entries) = std::fs::read_dir("/sys/class/hwmon") else {
        return String::new();
    };
    let mut fallback = String::new();
    for entry in entries.flatten() {
        let name = std::fs::read_to_string(entry.path().join("name")).unwrap_or_default();
        let name = name.trim();
        let path = entry.path().join("temp1_input");
        if !path.is_file() {
            continue;
        }
        let text = path.display().to_string();
        let cpu = matches!(name, "k10temp" | "coretemp" | "zenpower");
        if cpu {
            return text;
        }
        if fallback.is_empty() {
            fallback = text;
        }
    }
    fallback
}

fn find_gpu(bus: Option<u32>) -> String {
    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
        return String::new();
    };
    let mut best = String::new();
    let mut used_best = 0u64;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let dev = entry.path().join("device");
        if os::read_u64_file(&dev.join("gpu_busy_percent").display().to_string()).is_none() {
            continue;
        }
        if let Some(bus) = bus {
            let Ok(real) = std::fs::canonicalize(&dev) else {
                continue;
            };
            let Some(base) = real.file_name().and_then(|text| text.to_str()) else {
                continue;
            };
            let mut parts = base.split(':');
            let (_dom, found) = (parts.next(), parts.next());
            if found.and_then(|text| u32::from_str_radix(text, 16).ok()) != Some(bus) {
                continue;
            }
        }
        let used =
            os::read_u64_file(&dev.join("mem_info_vram_used").display().to_string()).unwrap_or(0);
        if best.is_empty() || used > used_best {
            best = dev.display().to_string();
            used_best = used;
        }
    }
    best
}
