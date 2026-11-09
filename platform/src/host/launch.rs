//! Runs this executable again with one extra environment variable.

use super::{argv::Argv, process};
use crate::{Result, os, time};

/// Stdout and stderr are written into `output`, truncated to its length.
/// `timeout_ms` `None` waits without a limit. The value is the exit code.
///
/// The added variable is removed afterwards, including one that was already set.
pub fn run_self(
    env_name: &str,
    env_value: &str,
    output: &mut [u8],
    timeout_ms: Option<u32>,
) -> Result<i32> {
    let argv = Argv::current();
    let mut exe = [0u8; 4096];
    if argv.is_empty() || process::exe_path(&mut exe).is_err() {
        return Err(crate::Error::Unavailable);
    }
    let exe = std::ffi::CStr::from_bytes_until_nul(&exe).map_err(|_| crate::Error::Unavailable)?;
    let mut pipes = [0; 2];
    os::posix(unsafe { libc::pipe2(pipes.as_mut_ptr(), libc::O_CLOEXEC) })?;
    let mut actions = unsafe { std::mem::zeroed() };
    if unsafe { libc::posix_spawn_file_actions_init(&mut actions) } != 0 {
        unsafe {
            libc::close(pipes[0]);
            libc::close(pipes[1]);
        }
        return os::fail();
    }
    unsafe {
        libc::posix_spawn_file_actions_adddup2(&mut actions, pipes[1], 1);
        libc::posix_spawn_file_actions_adddup2(&mut actions, pipes[1], 2);
    }
    let name = os::c_path(env_name)?;
    let value = os::c_path(env_value)?;
    unsafe { libc::setenv(name.as_ptr(), value.as_ptr(), 1) };
    let mut pid = 0;
    let spawned = unsafe {
        libc::posix_spawn(
            &mut pid,
            exe.as_ptr(),
            &actions,
            std::ptr::null(),
            argv.ptr(),
            process::environ(),
        )
    };
    unsafe {
        libc::unsetenv(name.as_ptr());
        libc::posix_spawn_file_actions_destroy(&mut actions);
        libc::close(pipes[1]);
    }
    if spawned != 0 {
        unsafe { libc::close(pipes[0]) };
        return Err(crate::Error::Os(spawned));
    }
    read_child(pipes[0], output);
    unsafe { libc::close(pipes[0]) };
    Ok(wait_child(pid, timeout_ms))
}

fn read_child(fd: libc::c_int, output: &mut [u8]) {
    let mut len = 0;
    let mut sink = [0u8; 512];
    while len + 1 < output.len() {
        let n = unsafe {
            libc::read(
                fd,
                output[len..].as_mut_ptr() as *mut libc::c_void,
                output.len() - 1 - len,
            )
        };
        if n > 0 {
            len += n as usize;
        } else if n == 0 || os::errno() != libc::EINTR {
            break;
        }
    }
    if !output.is_empty() {
        output[len] = 0;
    }
    loop {
        let n = unsafe { libc::read(fd, sink.as_mut_ptr() as *mut libc::c_void, sink.len()) };
        if n > 0 || (n < 0 && os::errno() == libc::EINTR) {
            continue;
        }
        break;
    }
}

fn wait_child(pid: libc::pid_t, timeout_ms: Option<u32>) -> i32 {
    let mut status = 0;
    let limited = timeout_ms.unwrap_or(0);
    let end = time::now_ns()
        .unwrap_or(0)
        .wrapping_add(u64::from(limited) * 1_000_000);
    loop {
        let waited = unsafe {
            libc::waitpid(
                pid,
                &mut status,
                if timeout_ms.is_some() {
                    libc::WNOHANG
                } else {
                    0
                },
            )
        };
        if waited != 0 {
            break;
        }
        if time::now_ns().unwrap_or(0) >= end {
            unsafe {
                libc::kill(pid, libc::SIGKILL);
                libc::waitpid(pid, &mut status, 0);
            }
            break;
        }
        let _ = time::sleep_ms(10);
    }
    if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else {
        128 + if libc::WIFSIGNALED(status) {
            libc::WTERMSIG(status)
        } else {
            0
        }
    }
}
