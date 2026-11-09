//! The current process's argument vector, from `/proc/self/cmdline`.

use std::ffi::CString;

pub(crate) struct Argv {
    args: Vec<CString>,
    ptrs: Vec<*mut libc::c_char>,
}

impl Argv {
    pub(crate) fn current() -> Self {
        let bytes = std::fs::read("/proc/self/cmdline").unwrap_or_default();
        let bytes = &bytes[..bytes.len().min(16383)];
        let mut args = Vec::new();
        for part in bytes.split(|byte| *byte == 0) {
            if part.is_empty() || args.len() == 255 {
                continue;
            }
            if let Ok(text) = CString::new(part) {
                args.push(text);
            }
        }
        let mut ptrs: Vec<*mut libc::c_char> = args
            .iter()
            .map(|arg| arg.as_ptr() as *mut libc::c_char)
            .collect();
        ptrs.push(std::ptr::null_mut());
        Self { args, ptrs }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.args.is_empty()
    }

    pub(crate) fn ptr(&self) -> *const *mut libc::c_char {
        self.ptrs.as_ptr()
    }
}
