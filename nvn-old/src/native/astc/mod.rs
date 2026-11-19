//! ASTC 2D LDR decoding. Altered Rust port of LAS Recomp astc.c at
//! da35b83a, via the working reference tex_astc.c. See LICENSE.
mod block;
mod endpoints;
mod ise;
mod mode;
mod partition;
mod tables;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Dimensions,
    Footprint,
    Bounds,
    Overflow,
    Allocation,
    InvalidBlock { x: u32, y: u32 },
}

/// Decode tightly packed ASTC blocks into tightly packed RGBA8. sRGB affects
/// endpoint expansion, not an extra transfer-function conversion of output.
pub fn decode(
    width: u32,
    height: u32,
    block_width: u32,
    block_height: u32,
    srgb: bool,
    bytes: &[u8],
) -> Result<Vec<u8>, Error> {
    if width == 0 || height == 0 {
        return Err(Error::Dimensions);
    }
    if !matches!(
        (block_width, block_height),
        (4, 4)
            | (5, 4)
            | (5, 5)
            | (6, 5)
            | (6, 6)
            | (8, 5)
            | (8, 6)
            | (8, 8)
            | (10, 5)
            | (10, 6)
            | (10, 8)
            | (10, 10)
            | (12, 10)
            | (12, 12)
    ) {
        return Err(Error::Footprint);
    }
    let bx = width.div_ceil(block_width);
    let by = height.div_ceil(block_height);
    let input_size = u64::from(bx)
        .checked_mul(by.into())
        .and_then(|n| n.checked_mul(16))
        .ok_or(Error::Overflow)?;
    if input_size > bytes.len() as u64 {
        return Err(Error::Bounds);
    }
    let output_size: usize = u64::from(width)
        .checked_mul(height.into())
        .and_then(|n| n.checked_mul(4))
        .ok_or(Error::Overflow)?
        .try_into()
        .map_err(|_| Error::Overflow)?;
    let mut out = Vec::new();
    out.try_reserve_exact(output_size)
        .map_err(|_| Error::Allocation)?;
    out.resize(output_size, 0);
    for y in 0..by {
        for x in 0..bx {
            let offset = ((u64::from(y) * u64::from(bx) + u64::from(x)) * 16) as usize;
            let encoded: &[u8; 16] = bytes[offset..offset + 16]
                .try_into()
                .map_err(|_| Error::Bounds)?;
            let mut texels = [0u8; 12 * 12 * 4];
            block::decode(
                encoded,
                block_width as usize,
                block_height as usize,
                srgb,
                &mut texels,
            )
            .map_err(|()| Error::InvalidBlock { x, y })?;
            let x0 = x * block_width;
            let y0 = y * block_height;
            let cw = (width - x0).min(block_width) as usize;
            let ch = (height - y0).min(block_height) as usize;
            for row in 0..ch {
                let target =
                    ((u64::from(y0) + row as u64) * u64::from(width) + u64::from(x0)) as usize * 4;
                let source = row * block_width as usize * 4;
                out[target..target + cw * 4].copy_from_slice(&texels[source..source + cw * 4]);
            }
        }
    }
    Ok(out)
}
