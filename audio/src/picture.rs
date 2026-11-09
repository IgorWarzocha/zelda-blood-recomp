//! I420 pictures and the NV12 layout both decoders hand to the guest.

/// One 8-bit I420 picture, the layout libvpx and dav1d show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct I420 {
    pub width: u16,
    pub height: u16,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    pub y_stride: usize,
    pub c_stride: usize,
}

impl I420 {
    pub fn solid(width: u16, height: u16, y: u8, u: u8, v: u8) -> Self {
        let cw = (width as usize + 1) / 2;
        let ch = (height as usize + 1) / 2;
        Self {
            width,
            height,
            y: vec![y; width as usize * height as usize],
            u: vec![u; cw * ch],
            v: vec![v; cw * ch],
            y_stride: width as usize,
            c_stride: cw,
        }
    }
}

pub fn chroma_width(width: u16) -> u32 {
    (width as u32 + 1) / 2
}

pub fn chroma_height(height: u16) -> u32 {
    (height as u32 + 1) / 2
}

/// Packed NV12: luma rows, then interleaved chroma rows. `ov_codec.c` `put_picture`.
pub fn i420_to_nv12(image: &I420) -> Vec<u8> {
    let width = image.width as usize;
    let height = image.height as usize;
    let cw = chroma_width(image.width) as usize;
    let ch = chroma_height(image.height) as usize;
    let mut nv12 = vec![0u8; width * height + 2 * cw * ch];
    for y in 0..height {
        let src = y * image.y_stride;
        nv12[y * width..y * width + width].copy_from_slice(&image.y[src..src + width]);
    }
    let uv_at = width * height;
    for y in 0..ch {
        let u = y * image.c_stride;
        let v = y * image.c_stride;
        let row = uv_at + y * 2 * cw;
        for x in 0..cw {
            nv12[row + 2 * x] = image.u[u + x];
            nv12[row + 2 * x + 1] = image.v[v + x];
        }
    }
    nv12
}

/// Movie frames are even, so chroma rows are `width / 2` pairs. `ov_movie.c` `to_nv12`.
pub fn i420_to_nv12_even(image: &I420) -> Vec<u8> {
    let width = image.width as usize;
    let height = image.height as usize;
    let cw = width / 2;
    let mut nv12 = vec![0u8; width * height + cw * height];
    for y in 0..height {
        let src = y * image.y_stride;
        nv12[y * width..y * width + width].copy_from_slice(&image.y[src..src + width]);
    }
    let uv = width * height;
    for y in 0..height / 2 {
        let u = &image.u[y * image.c_stride..];
        let v = &image.v[y * image.c_stride..];
        let row = uv + y * width;
        for x in 0..cw {
            nv12[row + 2 * x] = u[x];
            nv12[row + 2 * x + 1] = v[x];
        }
    }
    nv12
}

#[cfg(test)]
mod tests {
    use super::{I420, i420_to_nv12, i420_to_nv12_even};

    #[test]
    fn interleaves_chroma() {
        let image = I420::solid(2, 2, 1, 2, 3);
        assert_eq!(i420_to_nv12(&image), vec![1, 1, 1, 1, 2, 3]);
        assert_eq!(i420_to_nv12_even(&image), vec![1, 1, 1, 1, 2, 3]);
    }
}
