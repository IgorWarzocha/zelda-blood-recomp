//! Compiler subprocess control and dynamic-library address lookup.

mod owned_child;

pub use owned_child::{
    ChildInterrupt, CompilerToolBudget, configure_compiler, kill_compiler_group,
};

use crate::{Address, Result, os};

/// GNU build ID of the running executable, from its loaded ELF notes.
/// Missing identity is not interchangeable with a different build.
pub fn executable_build_id() -> Option<&'static [u8]> {
    static ID: std::sync::OnceLock<Option<Box<[u8]>>> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        unsafe extern "C" fn visit(
            info: *mut libc::dl_phdr_info,
            _: usize,
            out: *mut libc::c_void,
        ) -> libc::c_int {
            let info = unsafe { &*info };
            // The first object visited is the main executable. PT_NOTE is
            // only readable when its file extent falls inside a loaded span.
            let phdrs =
                unsafe { std::slice::from_raw_parts(info.dlpi_phdr, usize::from(info.dlpi_phnum)) };
            for note in phdrs.iter().filter(|hdr| hdr.p_type == libc::PT_NOTE) {
                let Some(end) = note.p_vaddr.checked_add(note.p_filesz) else {
                    continue;
                };
                if !phdrs.iter().any(|hdr| {
                    hdr.p_type == libc::PT_LOAD
                        && hdr.p_flags & libc::PF_R != 0
                        && hdr.p_vaddr <= note.p_vaddr
                        && hdr
                            .p_vaddr
                            .checked_add(hdr.p_filesz)
                            .is_some_and(|e| end <= e)
                }) {
                    continue;
                }
                let address = (info.dlpi_addr + note.p_vaddr) as *const u8;
                let mut data =
                    unsafe { std::slice::from_raw_parts(address, note.p_filesz as usize) };
                while data.len() >= 12 {
                    let word =
                        |offset| u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap());
                    let name_len = word(0) as usize;
                    let id_len = word(4) as usize;
                    let kind = word(8);
                    data = &data[12..];
                    let Some((name, rest)) = data.split_at_checked(name_len.next_multiple_of(4))
                    else {
                        break;
                    };
                    let Some((id, rest)) = rest.split_at_checked(id_len.next_multiple_of(4)) else {
                        break;
                    };
                    if kind == 3 && name.get(..name_len) == Some(b"GNU\0") && id_len != 0 {
                        let out = unsafe { &mut *out.cast::<Option<Box<[u8]>>>() };
                        *out = Some(id[..id_len].into());
                        break;
                    }
                    data = rest;
                }
            }
            1
        }
        let mut id: Option<Box<[u8]>> = None;
        unsafe { libc::dl_iterate_phdr(Some(visit), (&raw mut id).cast()) };
        id
    })
    .as_deref()
}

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
