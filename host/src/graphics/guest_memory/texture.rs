pub(super) mod builder;
pub(in crate::graphics::guest_memory) mod diagnostics;
mod image;
mod initialise;
mod region;
mod sharing;
pub(super) mod view;

use super::{pool::Pool, residency, *};
use nvn::guest_layout::{self as layout, Layout, TexDesc};
use std::{collections::BTreeMap, sync::Arc};

pub(in crate::graphics) use image::{PreparedTextureView, TextureUsage};
pub(in crate::graphics) use initialise::UnpackagedTexture;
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
    pub(in crate::graphics) fn view_format(&self) -> u32 {
        self.view.format(self.desc.format)
    }

    pub(super) fn backing_serial(&self) -> u64 {
        self.owner.pool.serial
    }

    pub(super) fn same_descriptor(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.owner, &other.owner) && self.view == other.view
    }
}

impl Resources {
    pub(in crate::graphics) fn report_sampled_history(&self) {
        if !platform::frame_trace::event_enabled("nvn_sampled_history_usage") {
            return;
        }
        if let Some(space) = self.space.as_ref()
            && let Ok(cache) = self.textures.shared.try_lock()
        {
            let budget = cache.sampled_history.clone();
            drop(cache);
            budget.report(space);
        }
    }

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
                let builder = call.read_array::<88>(x[1])?;
                self.initialize_texture(device, call, &builder)?;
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
