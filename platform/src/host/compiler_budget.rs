//! Share one isolated compiler's address budget with its current tool process.
use std::io;

pub struct CompilerToolBudget {
    original: libc::rlimit,
    tool_bytes: u64,
}

impl CompilerToolBudget {
    /// Only supervised compiler images carry this contract. Never change the
    /// shared guest/Vulkan host's process-wide address-space limit.
    pub fn acquire() -> io::Result<Option<Self>> {
        let value = match std::env::var("ZELDA_NATIVE_COMPILER_BUDGET") {
            Err(std::env::VarError::NotPresent) => return Ok(None),
            value => value.map_err(io::Error::other)?,
        };
        let total = value.parse::<u64>().map_err(io::Error::other)?;
        let mut original = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if unsafe { libc::getrlimit(libc::RLIMIT_AS, &mut original) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if total == 0 || original.rlim_cur != total || original.rlim_max < total {
            return Err(io::Error::other("compiler worker address budget mismatch"));
        }
        let status = std::fs::read_to_string("/proc/self/status")?;
        let current = status
            .lines()
            .find_map(|line| {
                line.strip_prefix("VmSize:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()?
                    .checked_mul(1024)
            })
            .ok_or_else(|| io::Error::other("compiler worker VmSize unavailable"))?;
        // Existing source/IR plus bounded pipe/output and writer-stack growth.
        // Both process ceilings must fit the ONE permit, not each spend it.
        let worker_bytes = current.saturating_add((total / 4).min(256u64 << 20));
        let tool_bytes = total
            .checked_sub(worker_bytes)
            .filter(|bytes| *bytes > 0)
            .ok_or_else(|| {
                io::Error::other("compiler memory allocation budget exhausted before tool spawn")
            })?;
        let limit = libc::rlimit {
            rlim_cur: worker_bytes,
            rlim_max: original.rlim_max,
        };
        if unsafe { libc::setrlimit(libc::RLIMIT_AS, &limit) } != 0 {
            return Err(io::Error::last_os_error());
        }
        eprintln!(
            "native.compiler_budget worker_as={worker_bytes} tool_as={tool_bytes} total_as={total}"
        );
        Ok(Some(Self {
            original,
            tool_bytes,
        }))
    }

    pub fn tool_bytes(&self) -> u64 {
        self.tool_bytes
    }
}

impl Drop for CompilerToolBudget {
    fn drop(&mut self) {
        if unsafe { libc::setrlimit(libc::RLIMIT_AS, &self.original) } != 0 {
            eprintln!(
                "native.compiler_budget restore failed: {}",
                io::Error::last_os_error()
            );
            // This contract is confined to an owned worker. Do not publish a
            // product or continue under an unknown process memory boundary.
            std::process::abort();
        }
    }
}
