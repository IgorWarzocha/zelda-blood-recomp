// Altered Rust port of nvn_tex.c (deko3d/MacNativeGames); see LICENSE.layout.
use super::{
    Block, Error, Layout, LevelGeometry, TexDesc, add, align, block_geometry, blocks, mip, mul,
    narrow,
};

struct Shape {
    dims: u32,
    layered: bool,
    w: u32,
    h: u32,
    z: u32,
}

fn shape(d: &TexDesc) -> Result<Shape, Error> {
    let (dims, layered, h, z) = match d.target {
        0 => (1, false, 1, 1),
        3 => (1, true, 1, d.height),
        2 => (3, false, d.height, d.depth),
        4 | 6 | 9 => (2, true, d.height, d.depth),
        8 => (2, true, d.height, 6),
        1 | 5 | 7 | 10 => (2, false, d.height, 1),
        _ => return Err(Error::Unsupported("texture target")),
    };
    if d.width == 0 || h == 0 {
        return Err(Error::Invalid("zero texture extent"));
    }
    if d.level_count() > 32 {
        return Err(Error::Invalid("mip level count"));
    }
    Ok(Shape {
        dims,
        layered,
        w: d.width,
        h,
        z: z.max(1),
    })
}

fn samples(d: &TexDesc) -> Result<(u32, u32), Error> {
    match d.samples {
        0 | 1 => Ok((1, 1)),
        2 => Ok((2, 1)),
        4 => Ok((2, 2)),
        8 => Ok((4, 2)),
        _ => Err(Error::Unsupported("sample count")),
    }
}

fn pick(gobs: u32) -> u32 {
    if gobs >= 16 {
        4
    } else if gobs >= 8 {
        3
    } else if gobs >= 4 {
        2
    } else if gobs >= 2 {
        1
    } else {
        0
    }
}

fn adjust(mut shift: u32, unit: u32, dim: u32) -> u32 {
    while shift > 0 && (unit << (shift - 1)) >= dim {
        shift -= 1;
    }
    shift
}

fn level(
    d: &TexDesc,
    s: &Shape,
    b: Block,
    l: u32,
    th: u32,
    td: u32,
) -> Result<LevelGeometry, Error> {
    let (sx, sy) = samples(d)?;
    let w = mip(narrow(mul(s.w.into(), sx.into())?)?, l);
    let h = mip(narrow(mul(s.h.into(), sy.into())?)?, l);
    let rows = if s.dims >= 2 { blocks(h, b.height) } else { 1 };
    let slices = if s.dims == 3 { mip(s.z, l) } else { 1 };
    Ok(LevelGeometry {
        row_bytes: narrow(mul(blocks(w, b.width).into(), b.bytes.into())?)?,
        rows,
        slices,
        base: 0,
        tile_h: adjust(th, 8, rows),
        tile_d: adjust(td, 1, slices),
        block: b,
    })
}

fn level_size(g: &LevelGeometry) -> Result<u64, Error> {
    let wt = blocks(g.row_bytes, 64);
    let ht = blocks(blocks(g.rows, 8), 1 << g.tile_h);
    let dt = blocks(g.slices, 1 << g.tile_d);
    mul(
        mul(mul(wt.into(), ht.into())?, dt.into())?,
        1u64 << (9 + g.tile_h + g.tile_d),
    )
}

fn offset(d: &TexDesc, s: &Shape, b: Block, l: u32, th: u32, td: u32) -> Result<u64, Error> {
    let mut out = 0;
    for i in 0..l {
        out = add(out, level_size(&level(d, s, b, i, th, td)?)?)?;
    }
    Ok(out)
}

fn layer_bytes(d: &TexDesc, s: &Shape, b: Block, th: u32, td: u32) -> Result<u64, Error> {
    let size = offset(d, s, b, d.level_count(), th, td)?;
    if !s.layered {
        return Ok(size);
    }
    let th = adjust(th, 8, blocks(s.h, b.height));
    let td = adjust(td, 1, s.z);
    align(size, 1 << (9 + th + td))
}

pub fn linear_stride(d: &TexDesc) -> Result<u32, Error> {
    let b = block_geometry(d.format)?;
    if d.stride != 0 {
        return Ok(d.stride);
    }
    narrow(align(
        mul(blocks(d.width, b.width).into(), b.bytes.into())?,
        if d.flags & 0x40 != 0 { 128 } else { 32 },
    )?)
}

pub fn layout(d: &TexDesc) -> Result<Layout, Error> {
    let b = block_geometry(d.format)?;
    let s = shape(d)?;
    samples(d)?;
    let mut out = Layout {
        size: 0,
        layer_size: 0,
        alignment: 512,
        layers: if s.layered { s.z } else { 1 },
        tile_h: 0,
        tile_d: 0,
    };
    if d.target == 10 {
        out.size = mul(b.bytes.into(), d.width.into())?;
        out.layer_size = out.size;
        out.alignment = if b.bytes == 12 { 4 } else { b.bytes.into() };
        return Ok(out);
    }
    if d.is_linear() {
        out.alignment = if d.flags & 0x40 != 0 { 128 } else { 32 };
        // NVN counts pixel rows, even for compressed formats; not block rows.
        out.size = mul(linear_stride(d)?.into(), s.h.into())?;
        out.layer_size = out.size;
        return Ok(out);
    }
    let (mut th, mut td) = (0, 0);
    if d.packaged != 0 {
        let p = d.packaged - 1;
        if s.dims >= 2 {
            th = u32::from(p & 15);
        }
        if s.dims == 3 {
            td = u32::from(p >> 4);
        }
    } else if s.dims == 2 {
        let (_, sy) = samples(d)?;
        let h = blocks(narrow(mul(s.h.into(), sy.into())?)?, b.height);
        th = pick(narrow(add(h.into(), u64::from(h / 2))?)? / 8);
    } else if s.dims == 3 {
        td = pick(narrow(add(s.z.into(), u64::from(s.z / 2))?)?);
    }
    let mut size = layer_bytes(d, &s, b, th, td)?;
    // Reference default MINIMAL_LAYOUT policy; no environment-dependent layouts.
    if d.flags & 0x200 != 0 && d.packaged == 0 {
        let minimal = layer_bytes(d, &s, b, 0, 0)?;
        if minimal != size {
            th = 0;
            td = 0;
            size = minimal;
        }
    }
    out.tile_h = th;
    out.tile_d = td;
    out.layer_size = size;
    out.size = mul(size, out.layers.into())?;
    Ok(out)
}

pub fn level_offset(d: &TexDesc, l: u32) -> Result<u64, Error> {
    if l >= d.level_count() {
        return Err(Error::Bounds);
    }
    let out = layout(d)?;
    if d.is_linear() || d.target == 10 {
        return Ok(0);
    }
    offset(
        d,
        &shape(d)?,
        block_geometry(d.format)?,
        l,
        out.tile_h,
        out.tile_d,
    )
}

pub fn level_geometry(d: &TexDesc, l: u32, layer: u32) -> Result<LevelGeometry, Error> {
    image_layout(d)?.level_geometry(d, l, layer)
}

pub(super) fn image_layout(d: &TexDesc) -> Result<Layout, Error> {
    if d.target == 10 {
        return Err(Error::Unsupported("buffer detile"));
    }
    layout(d)
}

impl Layout {
    /// Use the allocation retained with its original immutable description.
    /// Selection bounds remain live; this carries no mapping or content proof.
    pub(in crate::native) fn level_geometry(
        &self,
        d: &TexDesc,
        l: u32,
        layer: u32,
    ) -> Result<LevelGeometry, Error> {
        if d.target == 10 {
            return Err(Error::Unsupported("buffer detile"));
        }
        if l >= d.level_count() || layer >= self.layers {
            return Err(Error::Bounds);
        }
        if d.is_linear() && (l != 0 || layer != 0 || !matches!(d.target, 0 | 1 | 7)) {
            return Err(Error::Unsupported("linear target, level or layer"));
        }
        let shape = shape(d)?;
        let block = block_geometry(d.format)?;
        let mut g = level(d, &shape, block, l, self.tile_h, self.tile_d)?;
        let offset = if d.is_linear() {
            0
        } else {
            offset(d, &shape, block, l, self.tile_h, self.tile_d)?
        };
        g.base = add(mul(layer.into(), self.layer_size)?, offset)?;
        Ok(g)
    }
}
