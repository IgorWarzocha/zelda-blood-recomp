pub(super) mod builder;
mod image;
mod region;
mod sharing;
pub(super) mod view;

use super::{pool::Pool, residency, *};
use nvn::guest_layout::{self as layout, Layout, TexDesc};
use std::{collections::BTreeMap, sync::Arc};

pub(in crate::graphics) use image::{PreparedTextureView, TextureUsage};
pub(in crate::graphics) use region::ClearRegion;
pub(super) use region::native_raw_layout;
use view::View;

#[derive(Default)]
pub(super) struct Textures {
    shared: Arc<std::sync::Mutex<sharing::Cache>>,
    objects: BTreeMap<u64, Arc<Texture>>,
    serial: u64,
}

struct Texture {
    shared: Arc<std::sync::Mutex<sharing::Cache>>,
    serial: u64,
    space: crate::map::SharedSpace,
    pool: Arc<Pool>,
    desc: TexDesc,
    layout: Layout,
    storage: u64,
    swizzle: [u8; 4],
    depth_stencil: u32,
    single_window_image: bool,
    image: std::sync::Mutex<image::State>,
    registry: residency::Registry,
}

#[derive(Clone)]
pub(in crate::graphics) struct TextureBinding {
    owner: Arc<Texture>,
    view: View,
    pub desc: TexDesc,
    pub storage: u64,
    pub layout: Layout,
}

impl TextureBinding {
    pub(super) fn backing_serial(&self) -> u64 {
        self.owner.pool.serial
    }

    pub(super) fn same_descriptor(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.owner, &other.owner) && self.view == other.view
    }
}

impl Resources {
    pub(in crate::graphics) fn texture(
        &self,
        object: u64,
        view_address: u64,
    ) -> Result<TextureBinding, BootFault> {
        let owner = self
            .textures
            .objects
            .get(&object)
            .cloned()
            .ok_or_else(|| fault(("unknown NVN texture", object)))?;
        if !owner.pool.is_live() {
            return Err(fault(("NVN texture backing has been replaced", object)));
        }
        let view = if view_address == 0 {
            View::default()
        } else {
            View(super::super::read(view_address, 16)?.try_into().unwrap())
        };
        Ok(TextureBinding {
            desc: owner.desc,
            layout: owner.layout,
            storage: owner.storage,
            owner,
            view,
        })
    }

    pub(super) fn texture_call(
        &mut self,
        device: &mut nvn::Device,
        call: &mut Call<'_>,
        name: &str,
    ) -> Result<bool, BootFault> {
        let Some(op) = name.strip_prefix("nvnTexture") else {
            return Ok(false);
        };
        if op.starts_with("Pool") {
            return Ok(false);
        }
        let x = call.cpu.x;
        let obj = x[0];
        match op {
            "Initialize" => {
                let b = call.read(x[1], 88)?;
                let desc = builder::description(&b[8..48]);
                let geom = layout::layout(&desc).map_err(fault)?;
                let pool = self.pools.get(u64_at(&b, 48))?.clone();
                let offset = u64_at(&b, 56);
                let storage = self.pool_range(u64_at(&b, 48), offset, geom.size)?;
                if offset % geom.alignment != 0 {
                    return Err(fault(("unaligned NVN texture", offset, geom.alignment)));
                }
                let serial = add(self.textures.serial, 1)?;
                let packaged = u64_at(&b, 80);
                let initial = if packaged == 0 {
                    None
                } else {
                    if self.observe(call, [(storage, geom.size), (packaged, geom.size)], true)? {
                        return Ok(true);
                    }
                    let bytes = call.read(packaged, length(geom.size)?)?;
                    if let Some(source) = pool.source {
                        call.write(add(source, offset)?, &bytes)?;
                        None
                    } else {
                        self.textures
                            .shared
                            .lock()
                            .map_err(fault)?
                            .external_seed()?;
                        let work = device
                            .compile(|r| r.upload(storage, &bytes))
                            .map_err(fault)?;
                        self.submit_texels(device, work)?;
                        Some(bytes)
                    }
                };
                let mut object = [0; 128];
                object[..4].copy_from_slice(b"TEX\0");
                object[4..44].copy_from_slice(&b[8..48]);
                object[44..53].copy_from_slice(&b[64..73]);
                put64(&mut object, 56, geom.size);
                put64(&mut object, 64, geom.layer_size);
                put32(&mut object, 72, geom.alignment as u32);
                put32(&mut object, 76, geom.layers);
                put32(&mut object, 88, geom.tile_h);
                put32(&mut object, 92, geom.tile_d);
                put64(&mut object, 96, storage);
                put64(&mut object, 104, u64_at(&b, 48));
                put64(&mut object, 112, offset);
                put64(&mut object, 120, serial);
                call.write(obj, &object)?;
                let swizzle = builder::selectors(&b[8..48]);
                let depth_stencil = u32::from(b[73]);
                self.textures.objects.insert(
                    obj,
                    Arc::new(Texture {
                        shared: self.textures.shared.clone(),
                        serial,
                        space: self
                            .space
                            .clone()
                            .ok_or_else(|| fault("NVN texture without an address space"))?,
                        pool,
                        desc,
                        layout: geom,
                        storage,
                        swizzle,
                        depth_stencil,
                        single_window_image: matches!(desc.target, 1 | 7)
                            && desc.samples <= 1
                            && desc.level_count() == 1
                            && geom.layers == 1
                            && !matches!(desc.format, 0x31..=0x36),
                        image: std::sync::Mutex::new(image::State::new(initial)),
                        registry: self.images.clone(),
                    }),
                );
                self.textures.serial = serial;
                call.cpu.x[0] = 1;
            }
            "Finalize" => {
                call.write(obj, &[0; 4])?;
                self.textures.objects.remove(&obj);
            }
            "SetDebugLabel" => {}
            "ReadTexels" | "ReadTexelsStrided" | "WriteTexels" | "WriteTexelsStrided"
            | "FlushTexels" | "InvalidateTexels" => self.texel_call(device, call, op)?,
            _ => self.texture_query(call, op)?,
        }
        Ok(true)
    }

    fn texture_query(&self, call: &mut Call<'_>, op: &str) -> Result<(), BootFault> {
        let x = call.cpu.x;
        let texture = self
            .textures
            .objects
            .get(&x[0])
            .ok_or_else(|| fault(("unknown NVN texture", x[0])))?;
        let desc = &texture.desc;
        call.cpu.x[0] = match op {
            "GetTarget" => desc.target.into(),
            "GetFormat" => desc.format.into(),
            "GetFlags" => desc.flags.into(),
            "GetSamples" => desc.samples.into(),
            "GetWidth" => desc.width.into(),
            "GetHeight" => desc.height.into(),
            "GetDepth" => desc.depth.into(),
            "GetLevels" => desc.levels.into(),
            "GetStride" => desc.stride.into(),
            "GetDepthStencilMode" => texture.depth_stencil.into(),
            "GetStorageSize" => texture.layout.size,
            "GetStorageClass" => u64::from(desc.target != 10),
            "GetRawStorageClass" => 1,
            "GetZCullStorageSize" => 0,
            "GetDebugID" => texture.serial,
            "GetTextureAddress" => texture.storage,
            "GetMemoryPool" => u64_at(&call.read(add(x[0], 104)?, 8)?, 0),
            "GetMemoryOffset" => texture.storage - texture.pool.address,
            "GetViewOffset" => view::read(call, x[1])?.offset(desc, &texture.layout)?,
            "GetSwizzle" => {
                view::put_swizzle(call, &x[1..5], texture.swizzle)?;
                return Ok(());
            }
            "Compare" => {
                let other = self
                    .textures
                    .objects
                    .get(&x[1])
                    .ok_or_else(|| fault(("unknown NVN texture", x[1])))?;
                u64::from(
                    texture.pool.serial == other.pool.serial
                        && texture.storage == other.storage
                        && texture.desc == other.desc
                        && texture.swizzle == other.swizzle,
                )
            }
            _ => return Err(unsupported(&format!("nvnTexture{op}"), "texture operation")),
        };
        Ok(())
    }
}
