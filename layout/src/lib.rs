//! Guest module bases.
//!
//! Numbers and order match `recomp/layout.py`. The first present module starts
//! at [`FIRST_BASE`]. Each later base is the 2 MiB alignment of the previous
//! base plus that module's image size. The cursor after the last module must
//! stay at or below [`ADDRESS_LIMIT`]. `rtld` is not a module.
//!
//! `size` is the caller's NSO image size in bytes, including bss. `layout.h`
//! and `layout.json` remain outputs of the generator.

mod addr;
mod name;
mod place;

pub use addr::{align_up, GuestAddr, ADDRESS_LIMIT, ALIGN, FIRST_BASE};
pub use name::ModuleName;
pub use place::{place, LayoutEntry, LayoutError, ModuleLayout, PresentModule};
