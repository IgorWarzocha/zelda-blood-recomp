//! Copy one little-endian audren wire record.
//!
//! The host is little-endian, matching the guest records in `runtime/audren.h`.
//! `T` is a `repr(C)` record of integers and floats, with no references.

#![allow(unsafe_code)]

use std::mem::{MaybeUninit, size_of};

use crate::Error;

const _: () = assert!(cfg!(target_endian = "little"));

pub fn read_wire<T: Copy>(bytes: &[u8]) -> Result<T, Error> {
    if bytes.len() < size_of::<T>() {
        return Err(Error::Rejected("audio record is short"));
    }
    let mut slot = MaybeUninit::<T>::uninit();
    // Safety: `T` is a plain wire record. The source has `size_of::<T>()` bytes.
    // The copy finishes before the value is read, so padding is initialized too.
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            slot.as_mut_ptr().cast::<u8>(),
            size_of::<T>(),
        );
        Ok(slot.assume_init())
    }
}

pub fn write_wire<T: Copy>(value: &T, bytes: &mut [u8]) -> Result<(), Error> {
    if bytes.len() < size_of::<T>() {
        return Err(Error::Rejected("audio record is short"));
    }
    // Safety: the destination has room for the plain record. No reference is written.
    unsafe {
        std::ptr::copy_nonoverlapping(
            (value as *const T).cast::<u8>(),
            bytes.as_mut_ptr(),
            size_of::<T>(),
        );
    }
    Ok(())
}
