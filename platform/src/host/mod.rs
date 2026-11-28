//! Compiler subprocess control and dynamic-library address lookup.

mod owned_child;

pub use owned_child::{
    ChildInterrupt, CompilerToolBudget, configure_compiler, kill_compiler_group,
};

use crate::{Address, Result, os};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModuleAt {
    pub name: String,
    pub base: Address,
}

/// Module holding `addr`: file name without directories, and its load address.
pub fn module_of(addr: Address) -> Result<Option<ModuleAt>> {
    let mut info = unsafe { std::mem::zeroed() };
    if unsafe { libc::dladdr(addr.raw() as *const libc::c_void, &mut info) } == 0
        || info.dli_fname.is_null()
    {
        return Ok(None);
    }
    let full = unsafe { std::ffi::CStr::from_ptr(info.dli_fname) };
    let name = os::cstr_lossy(full);
    let name = name.rsplit('/').next().unwrap_or(&name).to_string();
    Ok(Some(ModuleAt {
        name,
        base: Address::from_raw(info.dli_fbase as u64),
    }))
}
