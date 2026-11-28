//! Linux ownership for compiler processes and their tool descendants.
use std::{
    io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::process::{CommandExt, ExitStatusExt},
    },
    process::{Child, Command, ExitStatus},
};

/// An interrupt capability, not wait or reap authority.
pub struct ChildInterrupt(OwnedFd);

impl ChildInterrupt {
    pub fn register(child: &mut Child) -> io::Result<Option<Self>> {
        if child.try_wait()?.is_some() {
            return Ok(None);
        }
        // Only the Child owner can reap it. If it exits here its PID stays
        // reserved until that owner next waits.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id() as libc::pid_t, 0u32) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(Self(unsafe { OwnedFd::from_raw_fd(fd as i32) })))
    }

    pub fn kill(&self) -> io::Result<()> {
        let ret = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.0.as_raw_fd(),
                libc::SIGKILL,
                std::ptr::null::<libc::siginfo_t>(),
                0u32,
            )
        };
        if ret < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn killed(status: ExitStatus) -> bool {
        status.signal() == Some(libc::SIGKILL)
    }
}

/// Install before spawn. The memory ceiling applies only to the new process
/// image and descendants, never to the host's shared Vulkan/guest heap.
pub fn configure_compiler(command: &mut Command, address_bytes: Option<u64>, group: bool) {
    let parent = unsafe { libc::getpid() };
    if group {
        command.process_group(0);
    }
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                libc::_exit(125);
            }
            // Allocator failures are reported through stderr and exit status.
            // Dumping a bounded compiler's entire heap stalls its admission
            // permit and every waiter while systemd writes the core.
            let core = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::setrlimit(libc::RLIMIT_CORE, &core) != 0 {
                return Err(io::Error::last_os_error());
            }
            if let Some(bytes) = address_bytes {
                let limit = libc::rlimit {
                    rlim_cur: bytes,
                    rlim_max: bytes,
                };
                if libc::setrlimit(libc::RLIMIT_AS, &limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

/// The caller must own and retain the unreaped group leader while calling.
pub fn kill_compiler_group(pid: u32) -> io::Result<()> {
    if pid == 0 || pid > i32::MAX as u32 {
        return Err(io::Error::other("invalid compiler process group"));
    }
    let result = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
    if result != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error);
        }
    }
    Ok(())
}

/// Share one isolated compiler's address budget with its current tool process.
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
