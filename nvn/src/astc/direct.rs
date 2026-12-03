//! Whole initialized ASTC arrays can decode their exact RGBA bytes directly
//! into the final image. The original encoded plane remains authoritative.
use super::{Format, Plane};
use crate::{Error, Surface, TextureInfo, allocation::Buffer, context::Context, kernel::Kernel};
use ash::vk;
use native_vk::graphics::{ASTC_DIRECT_IMAGE_SPIRV, ASTC_TABLES};
use std::sync::Arc;

pub(crate) const STORAGE_FORMAT: vk::Format = vk::Format::R8G8B8A8_UINT;
const MIN_BASE_BYTES: u64 = 32 << 20;

pub(crate) fn eligible(ctx: &Context, info: TextureInfo, format: Format) -> bool {
    if format.is_bc7() {
        return false;
    }
    let [w, h, d] = info.extent;
    let [x, y, z] = groups([w, h], format, info.layers);
    let limits = ctx.caps.limits.max_compute_work_group_count;
    if info.kind != vk::ImageType::TYPE_2D
        || d != 1
        || info.layers < 2
        || u64::from(w)
            .saturating_mul(h.into())
            .saturating_mul(info.layers.into())
            .saturating_mul(4)
            < MIN_BASE_BYTES
    {
        return false;
    }
    if x > limits[0] || y > limits[1] || z > limits[2] {
        decline("dispatch-shape");
        return false;
    }
    let features = |format| unsafe {
        ctx.instance
            .get_physical_device_format_properties(ctx.physical, format)
            .optimal_tiling_features
    };
    if !features(STORAGE_FORMAT).contains(vk::FormatFeatureFlags::STORAGE_IMAGE) {
        decline("rgba8ui-storage");
        return false;
    }
    if !features(format.decoded()).contains(vk::FormatFeatureFlags::SAMPLED_IMAGE) {
        decline("rgba8-sampled");
        return false;
    }
    true
}

pub(crate) fn decline(reason: &'static str) {
    platform::frame_trace::event("nvn_astc_direct_decline", format_args!("reason={reason}"));
}

pub(super) struct Pipeline {
    kernel: Kernel,
    layout: SetLayout,
    tables: Arc<Buffer>,
}

struct SetLayout(Arc<Context>, vk::DescriptorSetLayout);
impl Drop for SetLayout {
    fn drop(&mut self) {
        unsafe { self.0.vk.destroy_descriptor_set_layout(self.1, None) };
    }
}

impl Pipeline {
    pub(super) fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
        let binding = [vk::DescriptorSetLayoutBinding::default()
            .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::COMPUTE)];
        let layout = SetLayout(ctx.clone(), unsafe {
            ctx.vk.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&binding),
                None,
            )?
        });
        let kernel = Kernel::with_sets(
            ctx,
            ASTC_DIRECT_IMAGE_SPIRV,
            64,
            "nvn.astc_direct_image",
            &[layout.1],
        )?;
        let tables = Buffer::upload(ctx, &ASTC_TABLES)?;
        Ok(Self {
            kernel,
            layout,
            tables,
        })
    }
}

pub(crate) struct Seed {
    pipeline: Arc<Pipeline>,
    targets: Targets,
    mips: Vec<Mip>,
    rgba_bytes: u64,
}

// Neither view nor descriptor points back to Surface in Rust. The producer
// retains the destination through recording and actual physical retirement.
struct Targets {
    ctx: Arc<Context>,
    pool: vk::DescriptorPool,
    views: Vec<vk::ImageView>,
}
impl Drop for Targets {
    fn drop(&mut self) {
        unsafe {
            self.ctx.vk.destroy_descriptor_pool(self.pool, None);
            for view in self.views.drain(..) {
                self.ctx.vk.destroy_image_view(view, None);
            }
        }
    }
}

struct Mip {
    set: vk::DescriptorSet,
    groups: [u32; 3],
    push: [u8; 64],
}

impl Seed {
    pub(super) fn new(
        image: &Surface,
        format: Format,
        plane: &Plane,
        pipeline: Arc<Pipeline>,
    ) -> Result<Option<Self>, Error> {
        let info = image.0.info;
        debug_assert!(image.0.storage_seed);
        let ctx = &image.0.ctx;
        let mut plans = Vec::with_capacity(info.levels as usize);
        let mut rgba_bytes = 0;
        for (level, (source, pitch, len)) in plane.array_mips(info.layers).enumerate() {
            let [w, h, _] = info.extent.map(|n| (n >> level).max(1));
            let [bw, bh] = format.block;
            let bx = w.div_ceil(bw);
            let by = h.div_ceil(bh);
            let stride = u64::from(bx) * u64::from(by);
            if pitch != u64::from(bx)
                || stride.checked_mul(info.layers.into()) != Some(len)
                || len > u32::MAX.into()
            {
                decline("encoded-array-layout");
                return Ok(None);
            }
            rgba_bytes += u64::from(w) * u64::from(h) * u64::from(info.layers) * 4;
            let words = [
                0,
                0,
                w,
                h,
                bw,
                bh,
                bx,
                stride as u32,
                u32::from(format.srgb),
                bx,
            ];
            let addresses = [source, 0, pipeline.tables.address];
            let push = std::array::from_fn(|i| {
                if i < 40 {
                    words[i / 4].to_le_bytes()[i % 4]
                } else {
                    addresses[(i - 40) / 8].to_le_bytes()[i % 8]
                }
            });
            plans.push((groups([w, h], format, info.layers), push));
        }
        let d = &ctx.vk;
        let sizes = [vk::DescriptorPoolSize {
            ty: vk::DescriptorType::STORAGE_IMAGE,
            descriptor_count: info.levels,
        }];
        let pool = unsafe {
            d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(info.levels)
                    .pool_sizes(&sizes),
                None,
            )?
        };
        let mut targets = Targets {
            ctx: ctx.clone(),
            pool,
            views: Vec::with_capacity(plans.len()),
        };
        let layouts = vec![pipeline.layout.1; plans.len()];
        let sets = unsafe {
            d.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&layouts),
            )?
        };
        let mut mips = Vec::with_capacity(plans.len());
        for (level, ((groups, push), set)) in plans.into_iter().zip(sets).enumerate() {
            let mut usage =
                vk::ImageViewUsageCreateInfo::default().usage(vk::ImageUsageFlags::STORAGE);
            let view = unsafe {
                d.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .push_next(&mut usage)
                        .image(image.0.handle)
                        .view_type(vk::ImageViewType::TYPE_2D_ARRAY)
                        .format(STORAGE_FORMAT)
                        .subresource_range(
                            vk::ImageSubresourceRange::default()
                                .aspect_mask(vk::ImageAspectFlags::COLOR)
                                .base_mip_level(level as u32)
                                .level_count(1)
                                .layer_count(info.layers),
                        ),
                    None,
                )?
            };
            targets.views.push(view);
            let descriptor = [vk::DescriptorImageInfo::default()
                .image_view(view)
                .image_layout(vk::ImageLayout::GENERAL)];
            unsafe {
                d.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                        .image_info(&descriptor)],
                    &[],
                );
            }
            mips.push(Mip { set, groups, push });
        }
        Ok(Some(Self {
            pipeline,
            targets,
            mips,
            rgba_bytes,
        }))
    }

    pub(crate) fn record(&self, image: &Surface, cmd: vk::CommandBuffer) {
        let kernel = &self.pipeline.kernel;
        let d = &self.targets.ctx.vk;
        let bind = vk::PipelineBindPoint::COMPUTE;
        unsafe {
            d.cmd_bind_pipeline(cmd, bind, kernel.handle);
            for mip in &self.mips {
                d.cmd_bind_descriptor_sets(cmd, bind, kernel.layout, 0, &[mip.set], &[]);
                d.cmd_push_constants(
                    cmd,
                    kernel.layout,
                    vk::ShaderStageFlags::COMPUTE,
                    0,
                    &mip.push,
                );
                let [x, y, z] = mip.groups;
                d.cmd_dispatch(cmd, x, y, z);
            }
        }
        platform::frame_trace::event(
            "nvn_astc_direct_seed",
            format_args!(
                "image={:x} width={} height={} layers={} dispatches={} rgba_bytes={} pixel_copies=0",
                image.identity(),
                image.0.extent.width,
                image.0.extent.height,
                image.0.info.layers,
                self.mips.len(),
                self.rgba_bytes
            ),
        );
    }
}

fn groups([w, h]: [u32; 2], format: Format, layers: u32) -> [u32; 3] {
    let [bw, bh] = format.block;
    [
        w.div_ceil(bw).div_ceil((64 / (bw * bh)).max(1)),
        h.div_ceil(bh),
        layers,
    ]
}
