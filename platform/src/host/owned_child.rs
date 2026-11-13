//! Linux ownership for compiler processes and their tool descendants.
use std::{io, os::unix::process::CommandExt, process::Command};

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
