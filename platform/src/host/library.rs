//! A library loaded at run time. A bare name is searched in the system directories only.

use crate::{Result, os};

#[derive(Debug)]
pub struct Library {
    handle: *mut libc::c_void,
}

// The dynamic loader's handle may be used from any thread.
unsafe impl Send for Library {}
unsafe impl Sync for Library {}

impl Library {
    pub fn open(name: &str) -> Result<Self> {
        let name = os::c_path(name)?;
        let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            os::fail()
        } else {
            Ok(Self { handle })
        }
    }

    pub fn symbol(&self, name: &str) -> Result<*mut ()> {
        let name = os::c_path(name)?;
        let symbol = unsafe { libc::dlsym(self.handle, name.as_ptr()) };
        if symbol.is_null() {
            Err(crate::Error::Unavailable)
        } else {
            Ok(symbol as *mut ())
        }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { libc::dlclose(self.handle) };
    }
}
