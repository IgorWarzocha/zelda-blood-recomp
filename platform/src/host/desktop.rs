//! Clipboard text and opening a folder in the file manager.

use std::ffi::CString;
use std::sync::OnceLock;

use super::process;
use crate::{Result, os, thread};

pub fn set_clipboard(utf8: &str) -> Result<()> {
    let set = clipboard_set()?;
    let text = os::c_path(utf8)?;
    if unsafe { set(text.as_ptr()) } {
        Ok(())
    } else {
        Err(crate::Error::Unavailable)
    }
}

fn clipboard_set() -> Result<unsafe extern "C" fn(*const libc::c_char) -> bool> {
    static SET: OnceLock<usize> = OnceLock::new();
    let ptr = *SET.get_or_init(|| unsafe {
        let lib = libc::dlopen(c"libSDL3.so.0".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        let lib = if lib.is_null() {
            libc::dlopen(c"libSDL3.so".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL)
        } else {
            lib
        };
        if lib.is_null() {
            0
        } else {
            libc::dlsym(lib, c"SDL_SetClipboardText".as_ptr()) as usize
        }
    });
    if ptr == 0 {
        Err(crate::Error::Unavailable)
    } else {
        Ok(unsafe { std::mem::transmute(ptr) })
    }
}

/// Shows `path` in the file manager.
pub fn open_folder(path: &str) -> Result<()> {
    let info = os::stat_at(path)?;
    if !os::is_dir(info.st_mode) {
        return Err(crate::Error::Unavailable);
    }
    let mut attr = unsafe { std::mem::zeroed() };
    if unsafe { libc::posix_spawnattr_init(&mut attr) } != 0 {
        return os::fail();
    }
    unsafe { libc::posix_spawnattr_setflags(&mut attr, libc::POSIX_SPAWN_SETSID) };
    let file = CString::new("xdg-open").map_err(|_| crate::Error::Unavailable)?;
    let arg = os::c_path(path)?;
    let argv = [
        file.as_ptr() as *mut libc::c_char,
        arg.as_ptr() as *mut libc::c_char,
        std::ptr::null_mut(),
    ];
    let mut pid = 0;
    let spawned = unsafe {
        libc::posix_spawnp(
            &mut pid,
            file.as_ptr(),
            std::ptr::null(),
            &attr,
            argv.as_ptr(),
            process::environ(),
        )
    };
    unsafe { libc::posix_spawnattr_destroy(&mut attr) };
    if spawned != 0 {
        return Err(crate::Error::Os(spawned));
    }
    thread::Thread::spawn(
        move || unsafe {
            libc::waitpid(pid, std::ptr::null_mut(), 0);
        },
        Some("reap"),
        Some(64 << 10),
    )?;
    Ok(())
}
