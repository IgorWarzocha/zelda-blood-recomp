use super::ffi;
use super::{HwPicture, PictureOut, Surface, rejected};
use crate::Error;

pub(super) fn transfer(item: HwPicture) -> Result<PictureOut, Error> {
    let HwPicture { mut frame, end } = item;
    let result = materialize(frame);
    unsafe { ffi::av_frame_free(&mut frame) };
    let (nv12, width, height, pts) = result?;
    Ok(PictureOut {
        image: Surface {
            width,
            height,
            nv12,
        },
        pts,
        end,
    })
}

pub(super) fn finish_software(mut frame: *mut ffi::AVFrame) -> Result<PictureOut, Error> {
    let result = materialize(frame);
    unsafe { ffi::av_frame_free(&mut frame) };
    let (nv12, width, height, pts) = result?;
    Ok(PictureOut {
        image: Surface {
            width,
            height,
            nv12,
        },
        pts,
        end: false,
    })
}

fn materialize(frame: *mut ffi::AVFrame) -> Result<(crate::codec::Pixels, u16, u16, i64), Error> {
    let format = unsafe { (*frame).format };
    let width = unsafe { (*frame).width };
    let height = unsafe { (*frame).height };
    let pts = unsafe { (*frame).pts };
    let (width, height) = dimensions(width, height)?;
    if format == ffi::AVPixelFormat_AV_PIX_FMT_VULKAN {
        return download(frame, width, height, pts);
    }
    if format == ffi::AVPixelFormat_AV_PIX_FMT_YUV420P {
        return Ok((pack_i420(frame, width, height)?, width, height, pts));
    }
    Err(Error::Rejected("codec: unsupported AV1 picture"))
}

fn download(
    frame: *mut ffi::AVFrame,
    width: u16,
    height: u16,
    pts: i64,
) -> Result<(crate::codec::Pixels, u16, u16, i64), Error> {
    let w = usize::from(width);
    let h = usize::from(height);
    let cw = (w + 1) / 2;
    let ch = (h + 1) / 2;
    let uv_stride = cw * 2;
    let len = w * h + uv_stride * ch;
    let software = unsafe { ffi::av_frame_alloc() };
    if software.is_null() {
        return Err(Error::Rejected("codec: out of memory for an AV1 picture"));
    }
    let buffer = unsafe { ffi::av_buffer_alloc(len) };
    if buffer.is_null() {
        let mut software = software;
        unsafe { ffi::av_frame_free(&mut software) };
        return Err(Error::Rejected("codec: out of memory for an AV1 picture"));
    }
    unsafe {
        (*software).format = ffi::AVPixelFormat_AV_PIX_FMT_NV12;
        (*software).width = i32::from(width);
        (*software).height = i32::from(height);
        (*software).buf[0] = buffer;
        (*software).data[0] = (*buffer).data;
        (*software).data[1] = (*buffer).data.add(w * h);
        (*software).linesize[0] = w as i32;
        (*software).linesize[1] = uv_stride as i32;
        (*software).extended_data = (*software).data.as_mut_ptr();
    }
    let err = unsafe { ffi::av_hwframe_transfer_data(software, frame, 0) };
    if err < 0 {
        let mut software = software;
        unsafe { ffi::av_frame_free(&mut software) };
        return Err(rejected(err, "codec: AV1 decode failed"));
    }
    let nv12 = unsafe { adopt_nv12(software, w, h, uv_stride, ch, len)? };
    static REPORTED: std::sync::Once = std::sync::Once::new();
    REPORTED.call_once(|| {
        eprintln!(
            "codec.av1 first Vulkan picture transferred to NV12 width={width} height={height}"
        )
    });
    Ok((nv12, width, height, pts))
}

unsafe fn adopt_nv12(
    mut frame: *mut ffi::AVFrame,
    width: usize,
    height: usize,
    uv_stride: usize,
    chroma_rows: usize,
    len: usize,
) -> Result<crate::codec::Pixels, Error> {
    let tight = unsafe {
        (*frame).linesize[0] == width as i32
            && (*frame).linesize[1] == uv_stride as i32
            && !(*frame).data[0].is_null()
            && (*frame).data[1] == (*frame).data[0].add(width * height)
            && !(*frame).buf[0].is_null()
    };
    let pixels = if tight {
        let buf = unsafe { ffi::av_buffer_ref((*frame).buf[0]) };
        let ptr = unsafe { (*frame).data[0] as *const u8 };
        unsafe { ffi::av_frame_free(&mut frame) };
        if buf.is_null() {
            return Err(Error::Rejected("codec: out of memory for an AV1 picture"));
        }
        Ok(crate::codec::Pixels::mapped(PublishedBuffer {
            buf,
            ptr,
            len,
        }))
    } else {
        let packed = unsafe { compact(frame, width, height, uv_stride, chroma_rows) };
        unsafe { ffi::av_frame_free(&mut frame) };
        Ok(packed?.into())
    };
    pixels
}

unsafe fn compact(
    frame: *mut ffi::AVFrame,
    width: usize,
    height: usize,
    uv_stride: usize,
    chroma_rows: usize,
) -> Result<Vec<u8>, Error> {
    let mut packed = vec![0u8; width * height + uv_stride * chroma_rows];
    for row in 0..height {
        copy_row(frame, 0, row, &mut packed[row * width..(row + 1) * width])?;
    }
    for row in 0..chroma_rows {
        let offset = width * height + row * uv_stride;
        copy_row(frame, 1, row, &mut packed[offset..offset + uv_stride])?;
    }
    Ok(packed)
}

fn pack_i420(
    frame: *mut ffi::AVFrame,
    width: u16,
    height: u16,
) -> Result<crate::codec::Pixels, Error> {
    let w = usize::from(width);
    let h = usize::from(height);
    let cw = (w + 1) / 2;
    let ch = (h + 1) / 2;
    let mut nv12 = vec![0u8; w * h + 2 * cw * ch];
    for row in 0..h {
        copy_row(frame, 0, row, &mut nv12[row * w..(row + 1) * w])?;
    }
    for row in 0..ch {
        let u = row_ptr(frame, 1, row, cw)?;
        let v = row_ptr(frame, 2, row, cw)?;
        let u = unsafe { std::slice::from_raw_parts(u, cw) };
        let v = unsafe { std::slice::from_raw_parts(v, cw) };
        let output = &mut nv12[w * h + row * 2 * cw..][..2 * cw];
        for (pair, (&u, &v)) in output.chunks_exact_mut(2).zip(u.iter().zip(v)) {
            pair.copy_from_slice(&[u, v]);
        }
    }
    Ok(nv12.into())
}

fn row_ptr(
    frame: *mut ffi::AVFrame,
    index: usize,
    row: usize,
    len: usize,
) -> Result<*const u8, Error> {
    let data = unsafe { (*frame).data[index] };
    let stride = unsafe { (*frame).linesize[index] };
    if data.is_null() || stride == 0 || (stride.unsigned_abs() as usize) < len {
        return Err(Error::Rejected("codec: unsupported AV1 picture"));
    }
    Ok(unsafe { data.offset(stride as isize * row as isize) })
}

fn copy_row(
    frame: *mut ffi::AVFrame,
    index: usize,
    row: usize,
    dest: &mut [u8],
) -> Result<(), Error> {
    let ptr = row_ptr(frame, index, row, dest.len())?;
    dest.copy_from_slice(unsafe { std::slice::from_raw_parts(ptr, dest.len()) });
    Ok(())
}

fn dimensions(width: i32, height: i32) -> Result<(u16, u16), Error> {
    let width = u16::try_from(width).map_err(|_| Error::Rejected("codec: AV1 width overflows"))?;
    let height =
        u16::try_from(height).map_err(|_| Error::Rejected("codec: AV1 height overflows"))?;
    if width == 0 || height == 0 {
        return Err(Error::Rejected("codec: unsupported AV1 picture"));
    }
    Ok((width, height))
}

/// Immutable bytes from one transferred NV12 buffer.
pub(crate) struct PublishedBuffer {
    buf: *mut ffi::AVBufferRef,
    ptr: *const u8,
    len: usize,
}

unsafe impl Send for PublishedBuffer {}
unsafe impl Sync for PublishedBuffer {}

impl PublishedBuffer {
    pub(crate) fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl Drop for PublishedBuffer {
    fn drop(&mut self) {
        if !self.buf.is_null() {
            unsafe { ffi::av_buffer_unref(&mut self.buf) };
        }
    }
}
