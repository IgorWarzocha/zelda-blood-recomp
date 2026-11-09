//! A program with stdin and stdout piped here. stderr is discarded.
//! The pipes are created `O_CLOEXEC`, so one child does not inherit another's.

use std::os::fd::RawFd;

use super::process;
use crate::{Result, os};

#[derive(Debug)]
pub struct Child {
    pid: libc::pid_t,
    input: RawFd,
    output: RawFd,
}

impl Child {
    /// Starts `exe` with one optional argument.
    pub fn start(exe: &str, arg: Option<&str>) -> Result<Self> {
        let exe_c = os::c_path(exe)?;
        let arg_c = arg.map(os::c_path).transpose()?;
        let mut input = [0; 2];
        let mut output = [0; 2];
        os::posix(unsafe { libc::pipe2(input.as_mut_ptr(), libc::O_CLOEXEC) })?;
        if unsafe { libc::pipe2(output.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            close_pair(input);
            return os::fail();
        }
        let mut actions = unsafe { std::mem::zeroed() };
        if unsafe { libc::posix_spawn_file_actions_init(&mut actions) } != 0 {
            close_pair(input);
            close_pair(output);
            return os::fail();
        }
        unsafe {
            libc::posix_spawn_file_actions_adddup2(&mut actions, input[0], 0);
            libc::posix_spawn_file_actions_adddup2(&mut actions, output[1], 1);
            libc::posix_spawn_file_actions_addopen(
                &mut actions,
                2,
                c"/dev/null".as_ptr(),
                libc::O_WRONLY,
                0,
            );
        }
        let mut argv = [
            exe_c.as_ptr() as *mut libc::c_char,
            arg_c
                .as_ref()
                .map(|text| text.as_ptr() as *mut libc::c_char)
                .unwrap_or(std::ptr::null_mut()),
            std::ptr::null_mut(),
        ];
        if arg_c.is_none() {
            argv[1] = std::ptr::null_mut();
        }
        let mut pid = 0;
        let spawned = unsafe {
            libc::posix_spawn(
                &mut pid,
                exe_c.as_ptr(),
                &actions,
                std::ptr::null(),
                argv.as_ptr(),
                process::environ(),
            )
        };
        unsafe {
            libc::posix_spawn_file_actions_destroy(&mut actions);
            libc::close(input[0]);
            libc::close(output[1]);
        }
        if spawned != 0 {
            unsafe {
                libc::close(input[1]);
                libc::close(output[0]);
            }
            return Err(crate::Error::Os(spawned));
        }
        Ok(Self {
            pid,
            input: input[1],
            output: output[0],
        })
    }

    /// Kills the child and drops the pipes.
    pub fn stop(self) -> Result<()> {
        Ok(())
    }

    pub fn write_all(&mut self, data: &[u8]) -> Result<()> {
        os::write_all(self.input, data)
    }

    /// Bytes read, at least one on a live pipe. `Ok(0)` means the pipe broke.
    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        loop {
            let n = unsafe {
                libc::read(
                    self.output,
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                )
            };
            if n < 0 && os::errno() == libc::EINTR {
                continue;
            }
            if n < 0 {
                return os::fail();
            }
            return Ok(n as usize);
        }
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.input);
            libc::close(self.output);
            libc::kill(self.pid, libc::SIGKILL);
            libc::waitpid(self.pid, std::ptr::null_mut(), 0);
        }
    }
}

fn close_pair(pair: [RawFd; 2]) {
    unsafe {
        libc::close(pair[0]);
        libc::close(pair[1]);
    }
}
