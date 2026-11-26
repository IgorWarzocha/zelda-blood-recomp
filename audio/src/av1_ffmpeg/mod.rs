//! AV1 through libavcodec. Vulkan hardware frames on a RADV device when that
//! device opens; otherwise libdav1d. One guest NV12 materialization. Finished
//! NV12 is returned from the drain that produces it.
//!
//! FFmpeg owns the decode device. The renderer queue is not imported: movie
//! decode does not take the graphics queue, and the guest still consumes CPU
//! NV12, so a shared device would not remove the transfer.

#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::ffi::{CStr, CString};

use crate::Error;
use crate::codec::Packet;
use nv12::{finish_software, transfer};

mod nv12;
pub(crate) use nv12::PublishedBuffer;

#[allow(
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    dead_code,
    improper_ctypes,
    clippy::all
)]
pub(super) mod ffi {
    include!(env!("AV1_FFI"));
}
pub(super) mod err {
    include!(env!("AV1_ERR"));
}

/// `AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX`.
const HW_DEVICE_CTX: i32 = 0x01;
const WINDOW: usize = 3;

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

pub(super) struct HwPicture {
    pub(super) frame: *mut ffi::AVFrame,
    pub(super) end: bool,
}

pub(crate) struct Engine {
    ctx: *mut ffi::AVCodecContext,
    packet: *mut ffi::AVPacket,
    hw: bool,
    loaded: bool,
    input_end: bool,
    flush_sent: bool,
    av1_end: u8,
    produced: bool,
    trailing_eos: bool,
    inflight: VecDeque<HwPicture>,
}

// The worker owns the context and moves it to the decode thread.
unsafe impl Send for Engine {}

impl Engine {
    pub(crate) fn open() -> Result<Self, Error> {
        match std::env::var("ZELDA_AV1_DECODER").as_deref() {
            Ok("vulkan") | Err(std::env::VarError::NotPresent) => {
                if let Some(engine) = open_vulkan() {
                    return Ok(engine);
                }
            }
            Ok("dav1d") => {}
            _ => return Err(Error::Rejected("ZELDA_AV1_DECODER must be dav1d or vulkan")),
        }
        open_software()
    }

    pub(crate) fn flush(&mut self) {
        unsafe { ffi::avcodec_flush_buffers(self.ctx) };
        self.clear_inflight();
        if self.loaded {
            unsafe { ffi::av_packet_unref(self.packet) };
        }
        self.loaded = false;
        self.input_end = false;
        self.flush_sent = false;
        self.av1_end = 0;
        self.produced = false;
        self.trailing_eos = false;
    }

    pub(crate) fn take_trailing_eos(&mut self) -> bool {
        let trailing = self.trailing_eos;
        self.trailing_eos = false;
        trailing
    }

    pub(crate) fn backpressured(&self) -> bool {
        false
    }

    pub(crate) fn drain(
        &mut self,
        waiting: usize,
        packets: &mut VecDeque<Packet>,
    ) -> Result<Vec<PictureOut>, Error> {
        let mut out = Vec::new();
        while out.len() < waiting {
            match self.next_picture(packets)? {
                Some(picture) => out.push(picture),
                None => break,
            }
        }
        if self.trailing_eos {
            if let Some(last) = out.last_mut() {
                last.end = true;
                self.trailing_eos = false;
            }
        }
        Ok(out)
    }

    fn next_picture(
        &mut self,
        packets: &mut VecDeque<Packet>,
    ) -> Result<Option<PictureOut>, Error> {
        let mut blocked = false;
        loop {
            if self.av1_end == 2 || (self.hw && self.inflight.len() >= WINDOW) {
                return self.take_ready();
            }
            if let Some(frame) = self.pull()? {
                blocked = false;
                if self.hw {
                    self.inflight.push_back(HwPicture { frame, end: false });
                    continue;
                }
                let picture = finish_software(frame)?;
                self.produced = true;
                return Ok(Some(picture));
            }
            if blocked {
                return Err(Error::Rejected("codec: AV1 decode made no progress"));
            }
            if self.av1_end == 1 {
                self.av1_end = 2;
                if self.hw {
                    if let Some(last) = self.inflight.back_mut() {
                        last.end = true;
                    } else if !self.produced {
                        return Err(Error::Rejected(
                            "codec: AV1 end of movie without a decoded picture",
                        ));
                    } else {
                        self.trailing_eos = true;
                    }
                    return self.take_ready();
                }
                if !self.produced {
                    return Err(Error::Rejected(
                        "codec: AV1 end of movie without a decoded picture",
                    ));
                }
                self.trailing_eos = true;
                return Ok(None);
            }
            if !self.loaded {
                let Some(packet) = packets.pop_front() else {
                    if self.input_end && !self.flush_sent {
                        self.send_flush()?;
                        self.av1_end = 1;
                        continue;
                    }
                    return self.take_ready();
                };
                self.load(packet)?;
            }
            if self.loaded && self.send_loaded()? {
                blocked = true;
            }
        }
    }

    fn take_ready(&mut self) -> Result<Option<PictureOut>, Error> {
        let Some(item) = self.inflight.pop_front() else {
            return Ok(None);
        };
        let picture = transfer(item)?;
        self.produced = true;
        Ok(Some(picture))
    }

    fn load(&mut self, packet: Packet) -> Result<(), Error> {
        self.input_end = packet.end_of_stream;
        if packet.data.is_empty() {
            return Ok(());
        }
        let size = i32::try_from(packet.data.len())
            .map_err(|_| Error::Rejected("codec: AV1 packet is too large"))?;
        let err = unsafe { ffi::av_new_packet(self.packet, size) };
        if err < 0 {
            return Err(rejected(err, "codec: out of memory for an AV1 packet"));
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                packet.data.as_ptr(),
                (*self.packet).data,
                packet.data.len(),
            );
            (*self.packet).pts = packet.pts_ns;
        }
        self.loaded = true;
        Ok(())
    }

    fn send_loaded(&mut self) -> Result<bool, Error> {
        let err = unsafe { ffi::avcodec_send_packet(self.ctx, self.packet) };
        if err == err::EAGAIN {
            return Ok(true);
        }
        if err < 0 {
            return Err(rejected(err, "codec: AV1 decode failed"));
        }
        unsafe { ffi::av_packet_unref(self.packet) };
        self.loaded = false;
        Ok(false)
    }

    fn send_flush(&mut self) -> Result<(), Error> {
        let err = unsafe { ffi::avcodec_send_packet(self.ctx, std::ptr::null()) };
        if err < 0 && err != err::EOF {
            return Err(rejected(err, "codec: AV1 decode failed"));
        }
        self.flush_sent = true;
        Ok(())
    }

    fn pull(&mut self) -> Result<Option<*mut ffi::AVFrame>, Error> {
        let frame = unsafe { ffi::av_frame_alloc() };
        if frame.is_null() {
            return Err(Error::Rejected("codec: out of memory for an AV1 picture"));
        }
        let err = unsafe { ffi::avcodec_receive_frame(self.ctx, frame) };
        if err == err::EAGAIN || err == err::EOF {
            let mut frame = frame;
            unsafe { ffi::av_frame_free(&mut frame) };
            return Ok(None);
        }
        if err < 0 {
            let mut frame = frame;
            unsafe { ffi::av_frame_free(&mut frame) };
            return Err(rejected(err, "codec: AV1 decode failed"));
        }
        Ok(Some(frame))
    }

    fn clear_inflight(&mut self) {
        while let Some(mut item) = self.inflight.pop_front() {
            unsafe { ffi::av_frame_free(&mut item.frame) };
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.clear_inflight();
        if !self.packet.is_null() {
            unsafe { ffi::av_packet_free(&mut self.packet) };
        }
        if !self.ctx.is_null() {
            unsafe { ffi::avcodec_free_context(&mut self.ctx) };
        }
    }
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.hw {
            "libavcodec-vulkan"
        } else {
            "libavcodec-libdav1d"
        })
    }
}

fn open_vulkan() -> Option<Engine> {
    let mut device = std::ptr::null_mut();
    let name = CString::new("RADV").ok()?;
    let err = unsafe {
        ffi::av_hwdevice_ctx_create(
            &mut device,
            ffi::AVHWDeviceType_AV_HWDEVICE_TYPE_VULKAN,
            name.as_ptr(),
            std::ptr::null_mut(),
            0,
        )
    };
    if err < 0 || device.is_null() {
        eprintln!(
            "codec.av1 Vulkan decode unavailable fallback=libdav1d reason={}",
            error_text(err)
        );
        return None;
    }
    let codec = unsafe { ffi::avcodec_find_decoder(ffi::AVCodecID_AV_CODEC_ID_AV1) };
    if codec.is_null() || !vulkan_config(codec) {
        unsafe { ffi::av_buffer_unref(&mut device) };
        eprintln!(
            "codec.av1 Vulkan decode unavailable fallback=libdav1d reason=av1 vulkan hwaccel missing"
        );
        return None;
    }
    let ctx = unsafe { ffi::avcodec_alloc_context3(codec) };
    if ctx.is_null() {
        unsafe { ffi::av_buffer_unref(&mut device) };
        return None;
    }
    unsafe {
        (*ctx).hw_device_ctx = device;
        (*ctx).get_format = Some(vulkan_format);
        (*ctx).thread_count = 1;
    }
    let err = unsafe { ffi::avcodec_open2(ctx, codec, std::ptr::null_mut()) };
    if err < 0 {
        eprintln!(
            "codec.av1 Vulkan decode unavailable fallback=libdav1d reason={}",
            error_text(err)
        );
        let mut ctx = ctx;
        unsafe { ffi::avcodec_free_context(&mut ctx) };
        return None;
    }
    eprintln!(
        "codec.av1 native_decoder=libavcodec-vulkan device_selector=RADV handoff=hwframe-to-guest-NV12"
    );
    engine(ctx, true)
}

fn open_software() -> Result<Engine, Error> {
    let name = CString::new("libdav1d").unwrap();
    let codec = unsafe { ffi::avcodec_find_decoder_by_name(name.as_ptr()) };
    if codec.is_null() {
        return Err(Error::Rejected(
            "codec: libavcodec could not open the AV1 decoder",
        ));
    }
    let ctx = unsafe { ffi::avcodec_alloc_context3(codec) };
    if ctx.is_null() {
        return Err(Error::Rejected(
            "codec: libavcodec could not open the AV1 decoder",
        ));
    }
    if unsafe { (*ctx).priv_data.is_null() } {
        let mut ctx = ctx;
        unsafe { ffi::avcodec_free_context(&mut ctx) };
        return Err(Error::Rejected(
            "codec: libavcodec could not open the AV1 decoder",
        ));
    }
    let threads = std::thread::available_parallelism()
        .map(|count| count.get().min(16) as i32)
        .unwrap_or(1)
        .max(1);
    unsafe { (*ctx).thread_count = threads };
    let key = CString::new("max_frame_delay").unwrap();
    let err = unsafe { ffi::av_opt_set_int((*ctx).priv_data, key.as_ptr(), 2, 0) };
    if err < 0 {
        let mut ctx = ctx;
        unsafe { ffi::avcodec_free_context(&mut ctx) };
        return Err(rejected(
            err,
            "codec: libavcodec could not open the AV1 decoder",
        ));
    }
    let err = unsafe { ffi::avcodec_open2(ctx, codec, std::ptr::null_mut()) };
    if err < 0 {
        let mut ctx = ctx;
        unsafe { ffi::avcodec_free_context(&mut ctx) };
        return Err(rejected(
            err,
            "codec: libavcodec could not open the AV1 decoder",
        ));
    }
    eprintln!("codec.av1 native_decoder=libavcodec-libdav1d threads={threads} max_frame_delay=2");
    engine(ctx, false).ok_or(Error::Rejected(
        "codec: libavcodec could not open the AV1 decoder",
    ))
}

fn engine(ctx: *mut ffi::AVCodecContext, hw: bool) -> Option<Engine> {
    let packet = unsafe { ffi::av_packet_alloc() };
    if packet.is_null() {
        let mut ctx = ctx;
        unsafe { ffi::avcodec_free_context(&mut ctx) };
        return None;
    }
    Some(Engine {
        ctx,
        packet,
        hw,
        loaded: false,
        input_end: false,
        flush_sent: false,
        av1_end: 0,
        produced: false,
        trailing_eos: false,
        inflight: VecDeque::new(),
    })
}

fn vulkan_config(codec: *const ffi::AVCodec) -> bool {
    let mut index = 0;
    loop {
        let config = unsafe { ffi::avcodec_get_hw_config(codec, index) };
        if config.is_null() {
            return false;
        }
        let methods = unsafe { (*config).methods };
        let device = unsafe { (*config).device_type };
        let format = unsafe { (*config).pix_fmt };
        if methods & HW_DEVICE_CTX != 0
            && device == ffi::AVHWDeviceType_AV_HWDEVICE_TYPE_VULKAN
            && format == ffi::AVPixelFormat_AV_PIX_FMT_VULKAN
        {
            return true;
        }
        index += 1;
    }
}

unsafe extern "C" fn vulkan_format(
    _ctx: *mut ffi::AVCodecContext,
    formats: *const ffi::AVPixelFormat,
) -> ffi::AVPixelFormat {
    if formats.is_null() {
        return ffi::AVPixelFormat_AV_PIX_FMT_NONE;
    }
    let mut index = 0;
    loop {
        let format = unsafe { *formats.add(index) };
        if format == ffi::AVPixelFormat_AV_PIX_FMT_VULKAN
            || format == ffi::AVPixelFormat_AV_PIX_FMT_NONE
        {
            return format;
        }
        index += 1;
    }
}

pub(super) fn rejected(err: i32, reason: &'static str) -> Error {
    eprintln!("codec.av1 libavcodec: {}", error_text(err));
    Error::Rejected(reason)
}

pub(super) fn error_text(err: i32) -> String {
    let mut buf = [0u8; 128];
    unsafe { ffi::av_strerror(err, buf.as_mut_ptr().cast(), buf.len()) };
    CStr::from_bytes_until_nul(&buf)
        .unwrap_or(c"unknown")
        .to_string_lossy()
        .into_owned()
}
