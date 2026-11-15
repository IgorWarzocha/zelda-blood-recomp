//! AV1 packets directly to guest-layout NV12 through dav1d. Published by the existing
//! codec slot path. dav1d selects SIMD for the host CPU; this file sets only
//! bounded frame concurrency. Guest fences are published only after the real
//! display-order picture completes, not after accepting its compressed input.

#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::ffi::{c_int, c_void};

use crate::Error;
use crate::codec::Packet;

const EAGAIN: c_int = -11;
const I420_LAYOUT: c_int = 1;

#[repr(C)]
struct Dav1dData {
    data: *mut u8,
    size: usize,
    reference: *mut c_void,
    timestamp: i64,
    duration: i64,
    offset: i64,
    packet_size: usize,
    user_data: *const u8,
    user_ref: *mut c_void,
}

#[repr(C)]
struct Dav1dPicture {
    seq_hdr: *mut c_void,
    frame_hdr: *mut c_void,
    data: [*mut u8; 3],
    stride: [isize; 2],
    width: c_int,
    height: c_int,
    layout: c_int,
    depth: c_int,
    timestamp: i64,
    _tail: [u8; 192],
}

const _: () = {
    assert!(std::mem::size_of::<Dav1dData>() == 72);
    assert!(std::mem::offset_of!(Dav1dData, timestamp) == 24);
    assert!(std::mem::size_of::<Dav1dPicture>() == 272);
    assert!(std::mem::offset_of!(Dav1dPicture, data) == 16);
    assert!(std::mem::offset_of!(Dav1dPicture, timestamp) == 72);
};

#[link(name = "dav1d")]
unsafe extern "C" {
    fn dav1d_default_settings(settings: *mut u8);
    fn dav1d_open(ctx: *mut *mut c_void, settings: *const u8) -> c_int;
    fn dav1d_close(ctx: *mut *mut c_void);
    fn dav1d_send_data(ctx: *mut c_void, data: *mut Dav1dData) -> c_int;
    fn dav1d_get_picture(ctx: *mut c_void, picture: *mut Dav1dPicture) -> c_int;
    fn dav1d_picture_unref(picture: *mut Dav1dPicture);
    fn dav1d_data_unref(data: *mut Dav1dData);
    fn dav1d_data_create(data: *mut Dav1dData, size: usize) -> *mut u8;
    fn dav1d_flush(ctx: *mut c_void);
}

pub struct PictureOut {
    pub image: Surface,
    pub pts: i64,
    pub end: bool,
}

pub(crate) struct Surface {
    pub width: u16,
    pub height: u16,
    pub nv12: crate::codec::Pixels,
}

struct Held {
    image: Surface,
    pts: i64,
}

/// One dav1d decoder. dav1d returns display order, so a picture is published in
/// the drain that receives it. `held` is only a picture that did not fit in
/// that drain's `waiting` limit. Drop closes the context.
pub struct Engine {
    ctx: *mut c_void,
    input: Dav1dData,
    input_end: bool,
    av1_end: u8,
    produced: bool,
    trailing_eos: bool,
    held: Option<Held>,
}

// SAFETY: owns the context, pending dav1d data and copied picture. The guest
// registry serializes access; dav1d permits using a context from another thread.
unsafe impl Send for Engine {}

impl Engine {
    pub fn open() -> Result<Self, Error> {
        let mut settings = [0u8; 96];
        let threads = std::thread::available_parallelism()
            .map(|n| n.get().min(16) as i32)
            .unwrap_or(1)
            .max(1);
        // Safety: the 96-byte buffer matches Dav1dSettings on this dav1d 7 ABI.
        // The first two ints are n_threads and max_frame_delay. No Intel-only flag is set.
        unsafe { dav1d_default_settings(settings.as_mut_ptr()) };
        settings[0..4].copy_from_slice(&threads.to_ne_bytes());
        // The former low-latency setting of 1 serialized every frame even
        // though the movie already queues owned packets. Two frame contexts
        // allow native reference/row scheduling to overlap adjacent pictures;
        // the outer worker separately bounds ready NV12 lookahead to 3.
        settings[4..8].copy_from_slice(&2i32.to_ne_bytes());
        let mut ctx = std::ptr::null_mut();
        let err = unsafe { dav1d_open(&mut ctx, settings.as_ptr()) };
        if err < 0 || ctx.is_null() {
            return Err(Error::Rejected(
                "codec: dav1d could not initialize the AV1 decoder",
            ));
        }
        eprintln!("codec.av1 native_decoder=dav1d threads={threads} max_frame_delay=2");
        Ok(Self {
            ctx,
            input: zero_data(),
            input_end: false,
            av1_end: 0,
            produced: false,
            trailing_eos: false,
            held: None,
        })
    }

    pub fn flush(&mut self) {
        self.discard_input();
        unsafe { dav1d_flush(self.ctx) };
        self.input_end = false;
        self.av1_end = 0;
        self.produced = false;
        self.trailing_eos = false;
        self.held = None;
    }

    /// The last picture was already returned before end-of-stream was known.
    pub fn take_trailing_eos(&mut self) -> bool {
        let trailing = self.trailing_eos;
        self.trailing_eos = false;
        trailing
    }

    /// Publish at most `waiting` pictures, pulling packets from `queue`.
    ///
    /// A picture is returned from the call that pulls it out of dav1d. Holding
    /// it until the next picture forced the guest to finish a 60 Hz display
    /// period before the following submit could release it, so 60 fps film
    /// advanced at 30 fps. End-of-stream still marks the last picture.
    pub fn drain(
        &mut self,
        waiting: usize,
        queue: &mut VecDeque<Packet>,
    ) -> Result<Vec<PictureOut>, Error> {
        let mut out = Vec::new();
        let mut blocked = false;
        while self.av1_end != 2 {
            if let Some(held) = self.held.take() {
                if out.len() >= waiting {
                    self.held = Some(held);
                    break;
                }
                out.push(PictureOut {
                    image: held.image,
                    pts: held.pts,
                    end: false,
                });
                if out.len() >= waiting && self.av1_end == 0 {
                    break;
                }
                continue;
            }
            if let Some((image, pts)) = self.recv()? {
                blocked = false;
                self.produced = true;
                if out.len() >= waiting {
                    self.held = Some(Held { image, pts });
                    break;
                }
                out.push(PictureOut {
                    image,
                    pts,
                    end: false,
                });
                if out.len() >= waiting && self.av1_end == 0 {
                    break;
                }
                continue;
            }
            if blocked {
                return Err(Error::Rejected("codec: dav1d send/get made no progress"));
            }
            if self.av1_end == 1 {
                if let Some(last) = out.last_mut() {
                    last.end = true;
                } else if !self.produced {
                    return Err(Error::Rejected(
                        "codec: AV1 end of movie without a decoded picture",
                    ));
                } else {
                    self.trailing_eos = true;
                }
                self.av1_end = 2;
                break;
            }
            if self.input.size == 0 {
                let Some(packet) = queue.pop_front() else {
                    break;
                };
                self.load(packet)?;
            }
            if self.input.size != 0 && self.send()? {
                blocked = true;
                continue;
            }
            if self.input.size == 0 && self.input_end {
                self.av1_end = 1;
            }
        }
        Ok(out)
    }

    fn load(&mut self, packet: Packet) -> Result<(), Error> {
        self.input_end = packet.end_of_stream;
        if packet.data.is_empty() {
            return Ok(());
        }
        // Safety: data_create fills `input` and returns its buffer. The copy is
        // `packet.data.len()` bytes. dav1d takes ownership on a successful send.
        let buf = unsafe { dav1d_data_create(&mut self.input, packet.data.len()) };
        if buf.is_null() {
            return Err(Error::Rejected("codec: out of memory for an AV1 packet"));
        }
        unsafe { std::ptr::copy_nonoverlapping(packet.data.as_ptr(), buf, packet.data.len()) };
        self.input.timestamp = packet.pts_ns;
        Ok(())
    }

    /// `true` when dav1d asked for a picture before accepting more bytes.
    fn send(&mut self) -> Result<bool, Error> {
        let err = unsafe { dav1d_send_data(self.ctx, &mut self.input) };
        if err == EAGAIN {
            return Ok(true);
        }
        if err < 0 {
            return Err(Error::Rejected("codec: dav1d send packet failed"));
        }
        Ok(false)
    }

    fn recv(&mut self) -> Result<Option<(Surface, i64)>, Error> {
        let mut picture = zero_picture();
        let err = unsafe { dav1d_get_picture(self.ctx, &mut picture) };
        if err == EAGAIN {
            return Ok(None);
        }
        if err < 0 {
            return Err(Error::Rejected("codec: dav1d get picture failed"));
        }
        let copied = copy_picture(&picture);
        unsafe { dav1d_picture_unref(&mut picture) };
        copied.map(Some)
    }

    fn discard_input(&mut self) {
        if self.input.size != 0 || !self.input.data.is_null() {
            unsafe { dav1d_data_unref(&mut self.input) };
            self.input = zero_data();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.discard_input();
        if !self.ctx.is_null() {
            unsafe { dav1d_close(&mut self.ctx) };
        }
    }
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("av1")
    }
}

fn copy_picture(picture: &Dav1dPicture) -> Result<(Surface, i64), Error> {
    if picture.layout != I420_LAYOUT
        || picture.depth != 8
        || picture.width <= 0
        || picture.height <= 0
        || picture.width > u16::MAX as c_int
        || picture.height > u16::MAX as c_int
    {
        return Err(Error::Rejected("codec: unsupported AV1 picture"));
    }
    let width = picture.width as usize;
    let height = picture.height as usize;
    let cw = (width + 1) / 2;
    let ch = (height + 1) / 2;
    for (index, columns) in [(0, width), (1, cw), (2, cw)] {
        let stride = picture.stride[usize::from(index != 0)];
        if picture.data[index].is_null() || stride == 0 || stride.unsigned_abs() < columns {
            return Err(Error::Rejected("codec: unsupported AV1 picture"));
        }
    }
    let mut nv12 = vec![0u8; width * height + 2 * cw * ch];
    // dav1d retains its native reference surfaces. Materialize only the guest
    // layout, while the returned picture reference still owns all three planes.
    for row in 0..height {
        let source = unsafe {
            std::slice::from_raw_parts(
                picture.data[0].offset(picture.stride[0] * row as isize),
                width,
            )
        };
        nv12[row * width..(row + 1) * width].copy_from_slice(source);
    }
    for row in 0..ch {
        let u = unsafe {
            std::slice::from_raw_parts(picture.data[1].offset(picture.stride[1] * row as isize), cw)
        };
        let v = unsafe {
            std::slice::from_raw_parts(picture.data[2].offset(picture.stride[1] * row as isize), cw)
        };
        let output = &mut nv12[width * height + row * 2 * cw..][..2 * cw];
        for (pair, (&u, &v)) in output.chunks_exact_mut(2).zip(u.iter().zip(v)) {
            pair.copy_from_slice(&[u, v]);
        }
    }
    let image = Surface {
        width: picture.width as u16,
        height: picture.height as u16,
        nv12: nv12.into(),
    };
    Ok((image, picture.timestamp))
}

fn zero_data() -> Dav1dData {
    Dav1dData {
        data: std::ptr::null_mut(),
        size: 0,
        reference: std::ptr::null_mut(),
        timestamp: i64::MIN,
        duration: 0,
        offset: -1,
        packet_size: 0,
        user_data: std::ptr::null(),
        user_ref: std::ptr::null_mut(),
    }
}

fn zero_picture() -> Dav1dPicture {
    Dav1dPicture {
        seq_hdr: std::ptr::null_mut(),
        frame_hdr: std::ptr::null_mut(),
        data: [std::ptr::null_mut(); 3],
        stride: [0; 2],
        width: 0,
        height: 0,
        layout: 0,
        depth: 0,
        timestamp: 0,
        _tail: [0; 192],
    }
}
