//! VP9 packets to I420 through libvpx. The picture is what [`crate::codec::VideoDecoder`]
//! and the movie worker already publish. libvpx picks the CPU path; nothing here
//! selects an Intel-only instruction set.

#![allow(unsafe_code)]

use std::ffi::{c_char, c_int, c_long, c_uint, c_void};

use crate::Error;
use crate::picture::I420;

const ABI: c_int = 12;
const ROW_MT: c_int = 268;
const I420: c_uint = 0x102;

#[repr(C)]
struct Ctx {
    name: *const c_char,
    iface: *mut c_void,
    err: c_int,
    _pad: c_int,
    err_detail: *const c_char,
    init_flags: c_long,
    config: *const c_void,
    private: *mut c_void,
}

#[repr(C)]
struct Cfg {
    threads: c_uint,
    width: c_uint,
    height: c_uint,
}

#[repr(C)]
struct Image {
    fmt: c_uint,
    _color: [c_uint; 2],
    _stored: [c_uint; 3],
    display_w: c_uint,
    display_h: c_uint,
    _render: [c_uint; 2],
    _chroma: [c_uint; 2],
    planes: [*mut u8; 4],
    stride: [c_int; 4],
    _rest: [u8; 40],
}

const _: () = {
    assert!(std::mem::size_of::<Ctx>() == 56);
    assert!(std::mem::size_of::<Cfg>() == 12);
    assert!(std::mem::size_of::<Image>() == 136);
    assert!(std::mem::offset_of!(Image, planes) == 48);
    assert!(std::mem::offset_of!(Image, display_w) == 24);
};

#[link(name = "vpx")]
unsafe extern "C" {
    fn vpx_codec_vp9_dx() -> *const c_void;
    fn vpx_codec_dec_init_ver(
        ctx: *mut Ctx,
        iface: *const c_void,
        cfg: *const Cfg,
        flags: c_long,
        ver: c_int,
    ) -> c_int;
    fn vpx_codec_decode(
        ctx: *mut Ctx,
        data: *const u8,
        size: c_uint,
        user: *mut c_void,
        deadline: c_long,
    ) -> c_int;
    fn vpx_codec_get_frame(ctx: *mut Ctx, iter: *mut *const c_void) -> *mut Image;
    fn vpx_codec_destroy(ctx: *mut Ctx) -> c_int;
    fn vpx_codec_control_(ctx: *mut Ctx, id: c_int, value: c_int) -> c_int;
    fn vpx_codec_error_detail(ctx: *mut Ctx) -> *const c_char;
}

pub enum Shown {
    Picture(I420),
    Empty,
    Failed,
}

/// One libvpx VP9 decoder. Drop destroys it.
pub struct Engine {
    ctx: Ctx,
    live: bool,
}

// SAFETY: owns the libvpx context. Registry access is serialized and no borrowed
// codec image survives decode(), so transferring ownership between threads is safe.
unsafe impl Send for Engine {}

impl Engine {
    pub fn open(width: u32, height: u32, threads: u32) -> Result<Self, Error> {
        let mut engine = Self {
            ctx: zero_ctx(),
            live: false,
        };
        let cfg = Cfg {
            threads,
            width,
            height,
        };
        // Safety: ctx is a zeroed codec context owned by this value. The interface
        // pointer is libvpx's VP9 decoder. ROW_MT is optional and its result is ignored,
        // matching ov_movie.c.
        let err =
            unsafe { vpx_codec_dec_init_ver(&mut engine.ctx, vpx_codec_vp9_dx(), &cfg, 0, ABI) };
        if err != 0 {
            return Err(Error::Rejected(
                "codec: libvpx could not initialize the VP9 decoder",
            ));
        }
        engine.live = true;
        unsafe { vpx_codec_control_(&mut engine.ctx, ROW_MT, 1) };
        Ok(engine)
    }

    pub fn decode(&mut self, packet: &[u8]) -> Result<Shown, Error> {
        if packet.is_empty() {
            return Ok(Shown::Empty);
        }
        if packet.len() > c_uint::MAX as usize {
            return Err(Error::Rejected("codec: VP9 packet is too large"));
        }
        // Safety: the context is live. `packet` outlives the call. The returned image
        // is valid until the next decode, and the copy finishes before that.
        let err = unsafe {
            vpx_codec_decode(
                &mut self.ctx,
                packet.as_ptr(),
                packet.len() as c_uint,
                std::ptr::null_mut(),
                0,
            )
        };
        if err != 0 {
            log_detail(&mut self.ctx, packet.len());
            return Ok(Shown::Failed);
        }
        let mut iter = std::ptr::null();
        let mut shown = None;
        loop {
            let image = unsafe { vpx_codec_get_frame(&mut self.ctx, &mut iter) };
            if image.is_null() {
                break;
            }
            if shown.is_none() {
                shown = Some(copy_i420(unsafe { &*image })?);
            }
        }
        Ok(shown.map(Shown::Picture).unwrap_or(Shown::Empty))
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if self.live {
            unsafe { vpx_codec_destroy(&mut self.ctx) };
            self.live = false;
        }
    }
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("vp9")
    }
}

fn zero_ctx() -> Ctx {
    Ctx {
        name: std::ptr::null(),
        iface: std::ptr::null_mut(),
        err: 0,
        _pad: 0,
        err_detail: std::ptr::null(),
        init_flags: 0,
        config: std::ptr::null(),
        private: std::ptr::null_mut(),
    }
}

fn copy_i420(image: &Image) -> Result<I420, Error> {
    if image.fmt != I420
        || image.display_w == 0
        || image.display_h == 0
        || image.display_w > u16::MAX as u32
        || image.display_h > u16::MAX as u32
    {
        return Err(Error::Rejected(
            "movie: VP9 frame layout differs from the configured size",
        ));
    }
    let width = image.display_w as usize;
    let height = image.display_h as usize;
    let cw = (width + 1) / 2;
    let ch = (height + 1) / 2;
    Ok(I420 {
        width: image.display_w as u16,
        height: image.display_h as u16,
        y: plane(image.planes[0], image.stride[0], width, height)?,
        u: plane(image.planes[1], image.stride[1], cw, ch)?,
        v: plane(image.planes[2], image.stride[2], cw, ch)?,
        y_stride: width,
        c_stride: cw,
    })
}

fn plane(data: *const u8, stride: c_int, width: usize, height: usize) -> Result<Vec<u8>, Error> {
    if data.is_null() || stride == 0 || stride.unsigned_abs() < width as u32 {
        return Err(Error::Rejected(
            "movie: VP9 frame layout differs from the configured size",
        ));
    }
    let mut out = vec![0u8; width * height];
    for row in 0..height {
        // Safety: libvpx's plane holds `height` rows of at least `width` bytes at `stride`.
        let src = unsafe {
            std::slice::from_raw_parts(data.offset(stride as isize * row as isize), width)
        };
        out[row * width..row * width + width].copy_from_slice(src);
    }
    Ok(out)
}

fn log_detail(ctx: &mut Ctx, bytes: usize) {
    let detail = unsafe { vpx_codec_error_detail(ctx) };
    let text = if detail.is_null() {
        "vp9 decode failed"
    } else {
        unsafe { std::ffi::CStr::from_ptr(detail) }
            .to_str()
            .unwrap_or("vp9 decode failed")
    };
    eprintln!("codec: VP9 packet of {bytes} bytes failed: {text}");
}
