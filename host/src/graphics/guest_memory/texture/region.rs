//! CPU texels have packed row/image strides; pool bytes retain NVN layout.
use super::*;
use nvn::abi::ImageAspectFlags as Aspect;
use std::ops::Range;

mod transfer;

pub(in crate::graphics) struct CopyRegions {
    pub regions: Vec<nvn::TextureRegion>,
    pub row_bytes: u64,
    pub image_bytes: u64,
    pub span_bytes: u64,
}

pub(in crate::graphics) struct ClearRegion {
    pub native: nvn::TextureRegion,
    pub layers: Range<u32>,
    pub whole: bool,
    pub format: u32,
}

impl TextureBinding {
    pub(in crate::graphics) fn clear_region(
        &self,
        raw: &[u8; 24],
        aspects: Aspect,
    ) -> Result<ClearRegion, BootFault> {
        let region = Region::resolve(self, raw, true)?;
        let [w, h, d] = region.extent;
        let desc = &self.desc;
        let dim = |n: u32| (n >> region.level).max(1);
        let whole = region.offset == [0; 3]
            && w == dim(desc.width)
            && h == if matches!(desc.target, 0 | 3) {
                1
            } else {
                dim(desc.height)
            }
            && (!region.volume || d == dim(desc.depth));
        let start = if region.volume {
            region.offset[2]
        } else {
            region.layer
        };
        Ok(ClearRegion {
            native: nvn::TextureRegion {
                level: region.level,
                layer: region.layer,
                offset: region.offset,
                extent: [w, h, if region.volume { d } else { 1 }],
                aspects,
            },
            layers: start..start + d,
            whole,
            format: self.view.format(desc.format),
        })
    }

    pub(in crate::graphics) fn copy_regions(
        &self,
        raw: &[u8; 24],
        row_stride: u64,
        image_stride: u64,
    ) -> Result<CopyRegions, BootFault> {
        let region = Region::new(self, raw)?;
        let strides = region.cpu_rows(0, row_stride, image_stride)?;
        let aspect = transfer_aspect(self, "NVN texture copy")?;
        let span = add(
            add(
                mul(strides.image, u64::from(region.extent[2] - 1))?,
                mul(strides.row, u64::from(region.rows - 1))?,
            )?,
            region.row,
        )?;
        Ok(CopyRegions {
            regions: region.regions(aspect),
            row_bytes: strides.row,
            image_bytes: strides.image,
            span_bytes: span,
        })
    }
}

fn transfer_aspect(texture: &TextureBinding, name: &str) -> Result<Aspect, BootFault> {
    let info = layout::format_info(texture.desc.format).map_err(fault)?;
    if info.conversion != layout::Conversion::None
        || info.expand_rgb
        || (info.depth && info.stencil)
    {
        return Err(unsupported(name, "converted texel transfer"));
    }
    Ok(if info.depth {
        Aspect::DEPTH
    } else if info.stencil {
        Aspect::STENCIL
    } else {
        Aspect::COLOR
    })
}

struct Region {
    level: u32,
    layer: u32,
    offset: [u32; 3],
    extent: [u32; 3],
    volume: bool,
    block: layout::Block,
    row: u64,
    rows: u32,
    packed_image: u64,
}

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_memory) struct Run {
    pub storage: u64,
    pub packed: usize,
    pub bytes: usize,
}

struct CpuRows {
    base: u64,
    row: u64,
    image: u64,
}

impl Region {
    fn new(texture: &TextureBinding, raw: &[u8; 24]) -> Result<Self, BootFault> {
        let desc = &texture.desc;
        if desc.samples > 1 || desc.target == 10 {
            return Err(unsupported(
                "nvnTexture texel rectangle",
                "multisample or texel buffer",
            ));
        }
        if texture.view.format(desc.format) != desc.format {
            return Err(unsupported(
                "nvnTexture texel rectangle",
                "format-reinterpreting view",
            ));
        }
        Self::resolve(texture, raw, false)
    }

    fn resolve(texture: &TextureBinding, raw: &[u8; 24], clear: bool) -> Result<Self, BootFault> {
        let desc = &texture.desc;
        if desc.target == 10 {
            return Err(unsupported("NVN texture rectangle", "texel buffer"));
        }
        let words: [u32; 6] = std::array::from_fn(|i| u32_at(raw, i * 4));
        if words.iter().any(|&n| n > i32::MAX as u32) || (!clear && words[3..].contains(&0)) {
            return Err(fault(("invalid NVN texel rectangle", words)));
        }
        let [x, y, z, mut width, mut height, mut depth] = words;
        let level = texture.view.levels(desc.level_count(), 0)?.start;
        let volume = desc.target == 2;
        let dim = |n: u32| (n >> level).max(1);
        let layers = if volume && clear {
            texture.view.layers(dim(desc.depth))?
        } else {
            texture.view.layers(texture.layout.layers)?
        };
        let limit = [
            dim(desc.width),
            if matches!(desc.target, 0 | 3) {
                1
            } else {
                dim(desc.height)
            },
            if volume && !clear {
                dim(desc.depth)
            } else {
                layers.end - layers.start
            },
        ];
        if clear {
            if width == 0 {
                width = limit[0].saturating_sub(x);
            }
            if height == 0 {
                height = limit[1].saturating_sub(y);
            }
            if depth == 0 {
                depth = 1;
            }
        }
        let [xe, ye, ze] = [x + width, y + height, z + depth];
        if width == 0 || height == 0 || xe > limit[0] || ye > limit[1] || ze > limit[2] {
            return Err(fault(("NVN texel rectangle exceeds view", words, limit)));
        }
        let block = layout::block_geometry(desc.format).map_err(fault)?;
        if x % block.width != 0
            || y % block.height != 0
            || (width % block.width != 0 && xe != limit[0])
            || (height % block.height != 0 && ye != limit[1])
        {
            return Err(fault((
                "NVN texel rectangle not on compressed block edges",
                words,
            )));
        }
        let row = u64::from(width.div_ceil(block.width)) * u64::from(block.bytes);
        let rows = height.div_ceil(block.height);
        let packed_image = mul(row, rows.into())?;
        mul(packed_image, depth.into())?;
        Ok(Self {
            level,
            layer: if volume { 0 } else { layers.start + z },
            offset: [
                x,
                y,
                if volume {
                    z + if clear { layers.start } else { 0 }
                } else {
                    0
                },
            ],
            extent: [width, height, depth],
            volume,
            block,
            row,
            rows,
            packed_image,
        })
    }

    fn regions(&self, aspects: Aspect) -> Vec<nvn::TextureRegion> {
        if self.volume {
            vec![nvn::TextureRegion {
                level: self.level,
                layer: 0,
                offset: self.offset,
                extent: self.extent,
                aspects,
            }]
        } else {
            (0..self.extent[2])
                .map(|i| nvn::TextureRegion {
                    level: self.level,
                    layer: self.layer + i,
                    offset: self.offset,
                    extent: [self.extent[0], self.extent[1], 1],
                    aspects,
                })
                .collect()
        }
    }

    fn bytes(&self) -> Result<usize, BootFault> {
        length(self.packed_image * u64::from(self.extent[2]))
    }

    fn covers_all(&self, texture: &TextureBinding) -> bool {
        let desc = &texture.desc;
        let h = if matches!(desc.target, 0 | 3) {
            1
        } else {
            desc.height
        };
        self.level == 0
            && desc.level_count() == 1
            && self.layer == 0
            && self.offset == [0; 3]
            && self.extent
                == [
                    desc.width,
                    h,
                    if self.volume {
                        desc.depth
                    } else {
                        texture.layout.layers
                    },
                ]
    }

    fn cpu_rows(&self, base: u64, row: u64, image: u64) -> Result<CpuRows, BootFault> {
        let row = if row == 0 { self.row } else { row };
        let tight = mul(row, self.rows.into())?;
        let image = if image == 0 { tight } else { image };
        if row < self.row || image < tight {
            return Err(fault((
                "NVN texel strides do not cover rectangle",
                row,
                image,
            )));
        }
        let end = add(mul(image, u64::from(self.extent[2] - 1))?, tight)?;
        add(base, end)?;
        Ok(CpuRows { base, row, image })
    }

    fn rows(&self, cpu: &CpuRows) -> Vec<(u64, u64)> {
        if cpu.row == self.row && cpu.image == self.packed_image {
            return vec![(cpu.base, self.packed_image * u64::from(self.extent[2]))];
        }
        (0..u64::from(self.extent[2]))
            .flat_map(|z| {
                (0..u64::from(self.rows))
                    .map(move |row| (cpu.base + z * cpu.image + row * cpu.row, self.row))
            })
            .collect()
    }

    fn raw_runs(&self, texture: &TextureBinding) -> Result<Vec<Run>, BootFault> {
        self.raw_geometry(&texture.desc, &texture.layout)
    }

    fn raw_geometry(&self, desc: &TexDesc, layout: &Layout) -> Result<Vec<Run>, BootFault> {
        let mut runs = Vec::new();
        let stride = if desc.is_linear() {
            layout::linear_stride(desc).map_err(fault)?
        } else {
            0
        };
        let x = self.offset[0] / self.block.width * self.block.bytes;
        let y = self.offset[1] / self.block.height;
        let row = u32::try_from(self.row).map_err(fault)?;
        for i in 0..self.extent[2] {
            let (layer, z) = if self.volume {
                (0, self.offset[2] + i)
            } else {
                (self.layer + i, 0)
            };
            let g = layout
                .level_geometry(desc, self.level, layer)
                .map_err(fault)?;
            for r in 0..self.rows {
                let packed = u64::from(i) * self.packed_image + u64::from(r) * self.row;
                let mut inner = 0;
                while inner < row {
                    let col = x + inner;
                    let n = if stride != 0 {
                        row
                    } else {
                        (row - inner).min(16 - col % 16)
                    };
                    let block_offset = if stride != 0 {
                        u64::from(y + r) * u64::from(stride) + u64::from(col)
                    } else {
                        layout::block_linear_offset(
                            col,
                            y + r,
                            z,
                            g.row_bytes,
                            g.rows,
                            g.tile_h,
                            g.tile_d,
                        )
                        .map_err(fault)?
                    };
                    let storage = add(g.base, block_offset)?;
                    fit(storage, n.into(), layout.size)?;
                    runs.push(Run {
                        storage,
                        packed: length(packed + u64::from(inner))?,
                        bytes: n as usize,
                    });
                    inner += n;
                }
            }
        }
        runs.sort_unstable_by_key(|r| r.storage);
        Ok(runs)
    }
}

pub(in crate::graphics::guest_memory) fn native_raw_layout(
    desc: &TexDesc,
    layout: &Layout,
    native: nvn::TextureRegion,
) -> Result<(Vec<Run>, usize), BootFault> {
    let block = layout::block_geometry(desc.format).map_err(fault)?;
    let row = u64::from(native.extent[0].div_ceil(block.width)) * u64::from(block.bytes);
    let rows = native.extent[1].div_ceil(block.height);
    let region = Region {
        level: native.level,
        layer: native.layer,
        offset: native.offset,
        extent: native.extent,
        volume: desc.target == 2,
        block,
        row,
        rows,
        packed_image: mul(row, rows.into())?,
    };
    let bytes = length(mul(region.packed_image, u64::from(region.extent[2]))?)?;
    Ok((region.raw_geometry(desc, layout)?, bytes))
}

fn mul(a: u64, b: u64) -> Result<u64, BootFault> {
    a.checked_mul(b)
        .ok_or_else(|| fault("NVN texel region size overflow"))
}

fn append_adjacent(ranges: &mut Vec<Range<u64>>, at: u64, n: u64) {
    if let Some(prev) = ranges.last_mut()
        && prev.end == at
    {
        prev.end += n;
    } else {
        ranges.push(at..at + n);
    }
}
