//! Resident image ABI entry points. Compiled to one PIC Rust object.
#![no_std]

#[allow(dead_code)]
#[path = "../src/image_abi.rs"]
mod image_abi;

use core::ptr::addr_of;
use image_abi::{Descriptor, Entry, EntryTable, RawTableV2};

unsafe extern "C" {
    static cg_image_descriptor: Descriptor;
    static cg_image_patch_table: RawTableV2;
    static cg_image_entries: EntryTable;
}

#[unsafe(no_mangle)]
pub extern "C" fn cg_describe() -> *const Descriptor {
    addr_of!(cg_image_descriptor)
}

#[unsafe(no_mangle)]
pub extern "C" fn cg_patch_metadata() -> *const RawTableV2 {
    addr_of!(cg_image_patch_table)
}

#[unsafe(no_mangle)]
pub extern "C" fn cg_lookup(pc: u64) -> Option<Entry> {
    // The producer admits the sorted PCs once. The final link resolves every
    // function relocation, and RELRO keeps the linked table immutable.
    let table = unsafe { &cg_image_entries };
    let mut first = 0;
    let mut rest = table.count;
    while rest != 0 {
        let half = rest / 2;
        let index = first + half;
        match unsafe { table.pcs.add(index).read() }.cmp(&pc) {
            core::cmp::Ordering::Equal => {
                return Some(unsafe { table.functions.add(index).read() });
            }
            core::cmp::Ordering::Less => {
                first = index + 1;
                rest -= half + 1;
            }
            core::cmp::Ordering::Greater => rest = half,
        }
    }
    None
}
