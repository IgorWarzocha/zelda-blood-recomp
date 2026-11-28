//! Copy a decoded NV12 picture out of a slot. `ov_read_nv12`.

use super::VideoDecoder;
use crate::Error;
use crate::picture::chroma_width;

impl VideoDecoder {
    pub fn read_nv12(
        &self,
        slot: usize,
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        luma: &mut [u8],
        luma_pitch: usize,
        chroma: &mut [u8],
        chroma_pitch: usize,
    ) -> Result<(), Error> {
        let Some(slot) = self.slots.get(slot) else {
            return Err(Error::Rejected("codec slot"));
        };
        let nv12 = slot.nv12.as_slice();
        if nv12.is_empty() || slot.width == 0 {
            return Ok(());
        }
        let picture_w = slot.width as usize;
        let picture_h = slot.height as usize;
        let x0 = (x as usize).min(picture_w);
        let y0 = (y as usize).min(picture_h);
        let rows = (height as usize).min(picture_h - y0);
        let cols = (width as usize).min(picture_w - x0);
        let row_bytes = cols.min(luma_pitch);
        for row in 0..rows {
            let src = (y0 + row) * picture_w + x0;
            let dst = row * luma_pitch;
            if dst + row_bytes <= luma.len() && src + row_bytes <= nv12.len() {
                luma[dst..dst + row_bytes].copy_from_slice(&nv12[src..src + row_bytes]);
            }
        }
        let uv = picture_w * picture_h;
        let cw = chroma_width(slot.width) as usize;
        let chroma_w = 2 * ((cols + 1) / 2);
        let chroma_h = (rows + 1) / 2;
        let chroma_x = 2 * (x0 / 2);
        let chroma_y = y0 / 2;
        let chroma_bytes = chroma_w.min(chroma_pitch);
        for row in 0..chroma_h {
            let src = uv + (chroma_y + row) * 2 * cw + chroma_x;
            let dst = row * chroma_pitch;
            if dst + chroma_bytes <= chroma.len() && src + chroma_bytes <= nv12.len() {
                chroma[dst..dst + chroma_bytes].copy_from_slice(&nv12[src..src + chroma_bytes]);
            }
        }
        Ok(())
    }
}
