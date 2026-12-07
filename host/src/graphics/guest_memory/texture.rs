pub(super) mod builder;
mod image;
mod initialise;
mod region;
mod sharing;
pub(super) mod view;

use super::{pool::Pool, residency, *};
use nvn::guest_layout::{self as layout, Layout, TexDesc};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
};

pub(in crate::graphics) use image::{PreparedTextureView, TextureUsage};
pub(in crate::graphics) use initialise::UnpackagedTexture;
pub(in crate::graphics) use region::ClearRegion;
pub(super) use region::native_raw_layout;
use view::View;

#[derive(Clone, Default)]
struct TextureMap(Arc<std::sync::RwLock<platform::fast_hash::FastHashMap<u64, Arc<Texture>>>>);

impl TextureMap {
    fn get(&self, object: u64) -> Result<Arc<Texture>, BootFault> {
        let objects = self
            .0
            .read()
            .map_err(|_| fault("NVN texture objects poisoned"))?;
        objects
            .get(&object)
            .cloned()
            .ok_or_else(|| fault(("unknown NVN texture", object)))
    }

    fn insert(&self, object: u64, texture: Arc<Texture>) -> Result<(), BootFault> {
        let replaced = {
            let mut objects = self
                .0
                .write()
                .map_err(|_| fault("NVN texture objects poisoned"))?;
            objects.insert(object, texture)
        };
        drop(replaced);
        Ok(())
    }

    fn remove(&self, object: u64) -> Result<(), BootFault> {
        let removed = {
            let mut objects = self
                .0
                .write()
                .map_err(|_| fault("NVN texture objects poisoned"))?;
            objects.remove(&object)
        };
        drop(removed);
        Ok(())
    }

    fn texture(&self, object: u64, view_address: u64) -> Result<TextureBinding, BootFault> {
        let owner = self.get(object)?;
        if !owner.pool.is_live() {
            return Err(fault(("NVN texture backing has been replaced", object)));
        }
        let view = if view_address == 0 {
            View::default()
        } else {
            let mut bytes = [0u8; 16];
            crate::active::read_guest(view_address, &mut bytes)
                .map_err(|detail| BootFault::Memory { detail })?;
            View::from_bytes(bytes)
        };
        Ok(TextureBinding {
            desc: owner.desc,
            layout: owner.layout,
            storage: owner.storage,
            owner,
            view,
        })
    }

    fn query(&self, call: &mut Call<'_>, op: &str) -> Result<(), BootFault> {
        let x = call.cpu.x;
        let texture = self.get(x[0])?;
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
                let other = self.get(x[1])?;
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

#[derive(Clone)]
pub(in crate::graphics) struct TextureObjects {
    objects: TextureMap,
    shared: Arc<std::sync::Mutex<sharing::Cache>>,
    serial: Arc<AtomicU64>,
    external_epoch: Arc<AtomicU64>,
    registry: residency::Registry,
}

impl TextureObjects {
    fn new(
        objects: TextureMap,
        shared: Arc<std::sync::Mutex<sharing::Cache>>,
        serial: Arc<AtomicU64>,
        external_epoch: Arc<AtomicU64>,
        registry: residency::Registry,
    ) -> Self {
        Self {
            objects,
            shared,
            serial,
            external_epoch,
            registry,
        }
    }

    fn next_serial(&self) -> Result<u64, BootFault> {
        next_texture_serial(&self.serial)
    }

    pub(in crate::graphics) fn texture(
        &self,
        object: u64,
        view_address: u64,
    ) -> Result<TextureBinding, BootFault> {
        self.objects.texture(object, view_address)
    }

    pub(in crate::graphics) fn invoke(
        &self,
        call: &mut Call<'_>,
        name: &str,
    ) -> Result<(), BootFault> {
        let Some(op) = name.strip_prefix("nvnTexture") else {
            return Err(unsupported(name, "texture operation"));
        };
        match op {
            "Finalize" => {
                let obj = call.cpu.x[0];
                call.write(obj, &[0; 4])?;
                self.objects.remove(obj)?;
            }
            "SetDebugLabel" => {}
            _ => self.objects.query(call, op)?,
        }
        Ok(())
    }
}

fn next_texture_serial(counter: &AtomicU64) -> Result<u64, BootFault> {
    let prev = counter.fetch_add(1, Ordering::Relaxed);
    add(prev, 1)
}

#[derive(Default)]
pub(super) struct Textures {
    shared: Arc<std::sync::Mutex<sharing::Cache>>,
    objects: TextureMap,
    serial: Arc<AtomicU64>,
    external_epoch: Arc<AtomicU64>,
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
    packaged: bool,
    external_epoch: u64,
    needs_storage: AtomicBool,
    direct_base: AtomicU32,
    direct_count: AtomicU32,
    direct_tic: AtomicU32,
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

    pub(in crate::graphics) fn mark_storage(&self) {
        if !self.owner.needs_storage.load(Ordering::Acquire) {
            self.owner.needs_storage.store(true, Ordering::Release);
        }
    }

    pub(in crate::graphics) fn note_direct(&self, base: u32, count: u32, tic: u32) {
        self.owner.direct_base.store(base, Ordering::Release);
        self.owner.direct_count.store(count, Ordering::Release);
        self.owner.direct_tic.store(tic, Ordering::Release);
    }

    pub(in crate::graphics) fn direct_ids(&self) -> Option<(u32, u32, u32)> {
        let tic = self.owner.direct_tic.load(Ordering::Acquire);
        if tic == u32::MAX {
            return None;
        }
        Some((
            self.owner.direct_base.load(Ordering::Acquire),
            self.owner.direct_count.load(Ordering::Acquire),
            tic,
        ))
    }

    pub(super) fn is_storage(&self) -> bool {
        self.owner.needs_storage.load(Ordering::Acquire)
    }

    pub(super) fn backing_serial(&self) -> u64 {
        self.owner.pool.serial
    }

    pub(super) fn same_descriptor(&self, other: &Self) -> bool {
        if self.view != other.view {
            return false;
        }
        if Arc::ptr_eq(&self.owner, &other.owner) {
            return true;
        }
        // Physical GPU-only unpackaged textures with identical backing, layout,
        // swizzle, and external-seed epoch map to the exact same Vulkan surface;
        // re-wrapping one in a fresh NVNtexture struct must not revoke cached
        // descriptor materials.
        !self.owner.pool.is_virtual()
            && self.owner.pool.source.is_none()
            && !self.owner.packaged
            && !other.owner.packaged
            && self.owner.external_epoch == other.owner.external_epoch
            && self.owner.pool.serial == other.owner.pool.serial
            && self.storage == other.storage
            && self.desc == other.desc
            && self.owner.swizzle == other.owner.swizzle
            && self.owner.depth_stencil == other.owner.depth_stencil
    }
}

impl Resources {
    pub(in crate::graphics) fn texture_objects(&self) -> TextureObjects {
        TextureObjects::new(
            self.textures.objects.clone(),
            self.textures.shared.clone(),
            self.textures.serial.clone(),
            self.textures.external_epoch.clone(),
            self.images.clone(),
        )
    }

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
        self.textures.objects.texture(object, view_address)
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
                self.textures.objects.remove(obj)?;
            }
            "SetDebugLabel" => {}
            "ReadTexels" | "ReadTexelsStrided" | "WriteTexels" | "WriteTexelsStrided"
            | "FlushTexels" | "InvalidateTexels" => self.texel_call(device, call, op)?,
            _ => self.texture_query(call, op)?,
        }
        Ok(true)
    }

    fn texture_query(&self, call: &mut Call<'_>, op: &str) -> Result<(), BootFault> {
        self.textures.objects.query(call, op)
    }
}
