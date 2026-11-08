//! libopus create, reset, decode, and destroy. The registry in `opus` owns the pointer.
//! libopus chooses the CPU path. This file does not set an Intel-only build.

#![allow(unsafe_code)]

use std::ffi::{c_int, c_void};

use crate::Error;

const RESET: c_int = 4028;

#[link(name = "opus")]
unsafe extern "C" {
    fn opus_decoder_create(rate: c_int, channels: c_int, error: *mut c_int) -> *mut c_void;
    fn opus_decoder_destroy(decoder: *mut c_void);
    fn opus_decode(
        decoder: *mut c_void,
        data: *const u8,
        len: c_int,
        pcm: *mut i16,
        frame_size: c_int,
        fec: c_int,
    ) -> c_int;
    fn opus_decoder_ctl(decoder: *mut c_void, request: c_int) -> c_int;
    fn opus_strerror(error: c_int) -> *const std::ffi::c_char;
}

pub fn create(rate: i32, channels: i32) -> Result<*mut c_void, Error> {
    let mut error = 0;
    // Safety: libopus allocates the decoder. A null or nonzero error is a failure
    // and nothing is kept.
    let decoder = unsafe { opus_decoder_create(rate, channels, &mut error) };
    if decoder.is_null() || error != 0 {
        eprintln!(
            "nn::codec: opus_decoder_create({rate}, {channels}): {}",
            strerror(error)
        );
        return Err(Error::Rejected("nn::codec: opus_decoder_create"));
    }
    Ok(decoder)
}

pub fn destroy(decoder: *mut c_void) {
    if !decoder.is_null() {
        unsafe { opus_decoder_destroy(decoder) };
    }
}

pub fn reset(decoder: *mut c_void) -> Result<(), Error> {
    // Safety: `decoder` is a live libopus decoder. RESET_STATE takes no extra argument.
    let err = unsafe { opus_decoder_ctl(decoder, RESET) };
    if err == 0 {
        Ok(())
    } else {
        Err(Error::InvalidArgument)
    }
}

pub fn decode(
    decoder: *mut c_void,
    packet: &[u8],
    pcm: &mut [i16],
    frame_size: i32,
) -> Result<i32, Error> {
    let len = c_int::try_from(packet.len()).map_err(|_| Error::InvalidArgument)?;
    // Safety: `pcm` holds `frame_size` samples per channel. An empty packet still
    // passes a non-null pointer with length 0, as the C override does.
    let got = unsafe {
        opus_decode(
            decoder,
            packet.as_ptr(),
            len,
            pcm.as_mut_ptr(),
            frame_size,
            0,
        )
    };
    if got < 0 {
        eprintln!("nn::codec: opus_decode: {}", strerror(got));
        return Err(Error::InvalidArgument);
    }
    Ok(got)
}

fn strerror(error: c_int) -> String {
    let ptr = unsafe { opus_strerror(error) };
    if ptr.is_null() {
        return String::from("opus error");
    }
    unsafe { std::ffi::CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}
