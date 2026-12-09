//! Bounded decoder for existing complete and interface-pending draw recipes.
use super::*;
use crate::graphics::guest_commands::graphics::Graphics;
use crate::graphics::guest_commands::graphics::Stream;
use crate::graphics::guest_shaders::GraphicsRequestLink;
use std::{io::Read, path::PathBuf};

const COMPLETE: &[u8; 8] = b"NVNGPS01";
const PENDING: &[u8; 8] = b"NVNGPS02";
const NATIVE: &[u8; 8] = b"NVNGPS03";
const BOUNDED: &[u8; 8] = b"NVNGPS04";
const DRAW: &[u8; 8] = b"NVNGPS05";
const DRAW_BOUNDED: &[u8; 8] = b"NVNGPS06";
const MAX_BYTES: u64 = 16_384;

pub(super) struct Record {
    pub identity: [u8; 32],
    pub mesh: bool,
    pub topology: vk::PrimitiveTopology,
    pub restart: bool,
    pub samples: vk::SampleCountFlags,
    pub negative: bool,
    pub requests: Vec<[u8; 32]>,
    pub graphics: Graphics,
    pub fixed: Fixed,
    pub colors: Arc<[vk::Format]>,
    pub bindings: Vec<vk::VertexInputBindingDescription>,
    pub attributes: Vec<vk::VertexInputAttributeDescription>,
}

impl Record {
    pub(super) fn read(path: &Path, caps: &nvn::GpuCaps) -> Result<Option<Self>, BootFault> {
        let mut bytes = Vec::new();
        fs::File::open(path)
            .map_err(fault)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(fault)?;
        let (header, payload) = bytes.split_at_checked(40).ok_or_else(malformed)?;
        if bytes.len() as u64 > MAX_BYTES
            || &header[8..] != n::preparation_digest(payload).as_slice()
        {
            return Err(malformed());
        }
        if let Some(key) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| stem.strip_prefix("native-"))
            && key != recipe_name(&header[8..])
        {
            return Err(malformed());
        }
        let pending = &header[..8] == PENDING;
        let bounded = &header[..8] == BOUNDED || &header[..8] == DRAW_BOUNDED;
        let dynamic_palette = &header[..8] == DRAW || &header[..8] == DRAW_BOUNDED;
        if !dynamic_palette
            && !pending
            && !bounded
            && &header[..8] != COMPLETE
            && &header[..8] != NATIVE
        {
            return Ok(None);
        }
        let mut r = Reader(payload);
        let count = r.count(8)?;
        let requests = (0..count)
            .map(|_| r.take())
            .collect::<Result<Vec<_>, _>>()?;
        let topology = r.word()?;
        let mesh = r.boolean()?;
        let samples = r.word()?;
        let negative = r.boolean()?;
        if !(1..=if mesh { 3 } else { 2 }).contains(&count)
            || mesh && (!caps.mesh_shader || pending || &header[..8] == COMPLETE)
            || negative && !caps.depth_clip_control
        {
            return Ok(None);
        }
        let Ok(topology) = raster::topology(u64::from(topology)) else {
            return Ok(None);
        };
        if topology == vk::PrimitiveTopology::PATCH_LIST
            || !matches!(samples, 1 | 2 | 4 | 8 | 16 | 32 | 64)
        {
            return Ok(None);
        }
        let mask = r.word()?;
        let coverage = r.boolean()?;
        let mut blend = [None; 8];
        for row in &mut blend {
            *row = Some(r.long()?);
        }
        let color = r.word()?;
        let channel_mask = r.word()?;
        let polygon = r.word()?;
        let depth_stencil = r.long()?;
        let stencil_values = [r.words::<3>()?.map(Some), r.words::<3>()?.map(Some)];
        let bias = r.words::<3>()?.map(f32::from_bits);
        let blend_color = r.words::<4>()?.map(f32::from_bits);
        let clamp = r.boolean()?;
        let discard = r.boolean()?;
        let restart = r.boolean()?;
        let line = f32::from_bits(r.word()?);
        let _patch_size = r.word()?;
        let colors = (0..r.count(8)?)
            .map(|_| r.format())
            .collect::<Result<Arc<[_]>, _>>()?;
        let depth = r.format()?;
        let stencil = r.format()?;
        let mut bindings = Vec::new();
        for _ in 0..r.count(32)? {
            let [binding, stride, rate] = r.words()?;
            if rate > 1 {
                return Ok(None);
            }
            bindings.push(vk::VertexInputBindingDescription {
                binding,
                stride,
                input_rate: vk::VertexInputRate::from_raw(rate as i32),
            });
        }
        let mut attributes = Vec::new();
        for _ in 0..r.count(32)? {
            let [location, binding, format, offset] = r.words()?;
            attributes.push(vk::VertexInputAttributeDescription {
                location,
                binding,
                format: vk::Format::from_raw(format as i32),
                offset,
            });
        }
        // Old records retained draw operands in the executable key. Only
        // GPS01/02 used all-zero + REPLACE to encode no rate attachment.
        let legacy = (!dynamic_palette).then(|| r.words::<16>()).transpose()?;
        let mut rate = vk::FragmentShadingRateCombinerOpKHR::from_raw(r.word()? as i32);
        if (pending || &header[..8] == COMPLETE)
            && legacy == Some([0; 16])
            && rate == vk::FragmentShadingRateCombinerOpKHR::REPLACE
        {
            rate = vk::FragmentShadingRateCombinerOpKHR::KEEP;
        }
        if rate != vk::FragmentShadingRateCombinerOpKHR::KEEP
            && !caps.fragment_rates.as_ref().is_some_and(|c| {
                rate == vk::FragmentShadingRateCombinerOpKHR::REPLACE
                    || c.nontrivial_combiners
                        && matches!(
                            rate,
                            vk::FragmentShadingRateCombinerOpKHR::MIN
                                | vk::FragmentShadingRateCombinerOpKHR::MAX
                        )
            })
        {
            return Ok(None);
        }
        let mut graphics = Graphics {
            sample_mask: Some(mask),
            alpha_to_coverage: Some(coverage),
            blend,
            color: Some(color),
            channel_mask: Some(channel_mask),
            polygon: Some(polygon),
            depth: Some(depth_stencil),
            stencil: stencil_values,
            depth_bias: Some(bias),
            blend_color: Some(blend_color),
            depth_clamp: Some(clamp),
            raster_discard: Some(discard),
            line_width: Some(line),
            ..Default::default()
        };
        if pending {
            if !bindings.is_empty() || !attributes.is_empty() {
                return Err(malformed());
            }
            graphics.attributes = Some(r.words()?);
            let mut streams = [Stream::default(); 16];
            for row in &mut streams {
                row.stride = r.word()?;
                row.divisor = r.word()?;
            }
            graphics.streams = Some(streams);
            let shading_bound = r.boolean()?;
            let shading_viewport = r.boolean()?;
            r.take::<128>()?;
            if shading_bound || shading_viewport {
                return Ok(None);
            }
            let Ok(fetch) = super::super::super::super::vertices::Vertices::new(
                &graphics,
                &mut guest_shaders::GraphicsInterface::default(),
            ) else {
                return Ok(None);
            };
            bindings = fetch.bindings;
            attributes = fetch.attributes;
        }
        if bounded {
            let bounds = r.words::<2>()?;
            if !bounds
                .iter()
                .all(|&w| (0.0..=1.0).contains(&f32::from_bits(w)))
            {
                return Err(malformed());
            }
            graphics.depth_bounds = Some(Some(bounds));
        }
        if !r.0.is_empty() {
            return Err(malformed());
        }
        let mut fixed = Fixed::key(
            &graphics,
            topology,
            restart,
            vk::SampleCountFlags::from_raw(samples),
            depth,
            stencil,
            negative,
            caps,
            mesh,
        );
        fixed.rate = if caps.fragment_rates.is_some()
            && rate != vk::FragmentShadingRateCombinerOpKHR::KEEP
        {
            vk::FragmentShadingRateCombinerOpKHR::REPLACE
        } else {
            rate
        };
        let result = Self {
            identity: header[8..].try_into().unwrap(),
            mesh,
            topology,
            restart,
            samples: vk::SampleCountFlags::from_raw(samples),
            negative,
            requests,
            graphics,
            fixed,
            colors,
            bindings,
            attributes,
        };
        Ok(result
            .compatible(
                caps,
                vk::SampleCountFlags::from_raw(samples),
                polygon,
                clamp,
                bounded && depth != vk::Format::UNDEFINED,
                restart,
                topology,
            )
            .then_some(result))
    }

    #[allow(clippy::too_many_arguments)]
    fn compatible(
        &self,
        caps: &nvn::GpuCaps,
        recorded_samples: vk::SampleCountFlags,
        recorded_polygon: u32,
        recorded_clamp: bool,
        recorded_depth_bounds: bool,
        recorded_restart: bool,
        recorded_topology: vk::PrimitiveTopology,
    ) -> bool {
        let p = &self.fixed;
        let limits = &caps.limits;
        let mut samples = if self.colors.iter().all(|&f| f == vk::Format::UNDEFINED)
            && p.depth == vk::Format::UNDEFINED
            && p.stencil == vk::Format::UNDEFINED
        {
            limits.framebuffer_no_attachments_sample_counts
        } else {
            vk::SampleCountFlags::from_raw(127)
        };
        if self.colors.iter().any(|&f| f != vk::Format::UNDEFINED) {
            samples &= limits.framebuffer_color_sample_counts;
        }
        if p.depth != vk::Format::UNDEFINED {
            samples &= limits.framebuffer_depth_sample_counts;
        }
        if p.stencil != vk::Format::UNDEFINED {
            samples &= limits.framebuffer_stencil_sample_counts;
        }
        let line = self.graphics.line_width.unwrap_or(1.);
        let polygon = (recorded_polygon >> 3) & 3;
        samples.contains(recorded_samples)
            && (p.depth == vk::Format::UNDEFINED
                || p.stencil == vk::Format::UNDEFINED
                || p.depth == p.stencil)
            && self.colors.len() <= limits.max_color_attachments as usize
            && (!recorded_clamp || caps.core.depth_clamp != 0)
            && (!recorded_depth_bounds || caps.core.depth_bounds != 0)
            && (polygon == 2 || caps.core.fill_mode_non_solid != 0)
            && line.is_finite()
            && line > 0.0
            && (line == 1.0 || caps.core.wide_lines != 0)
            && (!recorded_restart
                || matches!(
                    recorded_topology,
                    vk::PrimitiveTopology::LINE_STRIP
                        | vk::PrimitiveTopology::TRIANGLE_STRIP
                        | vk::PrimitiveTopology::TRIANGLE_FAN
                        | vk::PrimitiveTopology::LINE_STRIP_WITH_ADJACENCY
                        | vk::PrimitiveTopology::TRIANGLE_STRIP_WITH_ADJACENCY
                ))
            && self.bindings.iter().enumerate().all(|(i, b)| {
                b.binding < limits.max_vertex_input_bindings
                    && b.stride <= limits.max_vertex_input_binding_stride
                    && self.bindings[..i]
                        .iter()
                        .all(|other| other.binding != b.binding)
            })
            && self.attributes.iter().enumerate().all(|(i, a)| {
                a.location < limits.max_vertex_input_attributes
                    && a.offset <= limits.max_vertex_input_attribute_offset
                    && a.format != vk::Format::UNDEFINED
                    && self.bindings.iter().any(|b| b.binding == a.binding)
                    && self.attributes[..i]
                        .iter()
                        .all(|other| other.location != a.location)
            })
    }
}

pub(in crate::graphics::guest_commands::render::pipelines) struct Observation {
    pub identity: [u8; 32],
    pub name: String,
    pub existed: bool,
}

#[allow(clippy::too_many_arguments)]
pub(in crate::graphics::guest_commands::render::pipelines) fn publish(
    root: &Path,
    links: &[&GraphicsRequestLink],
    key: &Key,
    fetch: &Fetch,
    graphics: &dyn GraphicsRead,
    topology: vk::PrimitiveTopology,
    restart: bool,
    samples: vk::SampleCountFlags,
    negative: bool,
) -> Result<Option<Observation>, BootFault> {
    use crate::graphics::guest_commands::state_objects::{BLEND, COLOR, DEPTH, POLYGON};
    let primitive = match topology {
        vk::PrimitiveTopology::POINT_LIST => 0,
        vk::PrimitiveTopology::LINE_LIST => 1,
        vk::PrimitiveTopology::LINE_STRIP => 3,
        vk::PrimitiveTopology::TRIANGLE_LIST => 4,
        vk::PrimitiveTopology::TRIANGLE_STRIP => 5,
        vk::PrimitiveTopology::TRIANGLE_FAN => 6,
        vk::PrimitiveTopology::LINE_LIST_WITH_ADJACENCY => 10,
        vk::PrimitiveTopology::LINE_STRIP_WITH_ADJACENCY => 11,
        vk::PrimitiveTopology::TRIANGLE_LIST_WITH_ADJACENCY => 12,
        vk::PrimitiveTopology::TRIANGLE_STRIP_WITH_ADJACENCY => 13,
        _ => return Ok(None),
    };
    let f = &key.fixed;
    // Keep the complete first observed request on disk. Dynamic values no
    // longer multiply executable keys, but remain original draw operands.
    let stencil_values = std::array::from_fn::<_, 2, _>(|face| {
        let [read, write, reference] = graphics.stencil(face);
        [
            read.unwrap_or(u32::MAX),
            write.unwrap_or(u32::MAX),
            reference.unwrap_or(0),
        ]
    });
    let mut raw_color = graphics.color().unwrap_or(COLOR) & 0xfff;
    let mut raw_channel_mask = graphics.channel_mask().unwrap_or(u32::MAX);
    for slot in key.colors.len()..8 {
        raw_color &= !(1 << slot);
        raw_channel_mask &= !(15 << (4 * slot));
    }
    let raw_polygon = graphics.polygon().unwrap_or(POLYGON) & 0xff;
    let raw_depth_stencil = graphics.depth().unwrap_or(DEPTH) & ((1 << 39) - 1);
    let raw_mask = graphics.sample_mask().unwrap_or(u32::MAX);
    let raw_coverage = graphics.alpha_to_coverage().unwrap_or_default();
    let raw_clamp = graphics.depth_clamp().unwrap_or_default();
    let raw_discard = graphics.raster_discard().unwrap_or_default();
    let raw_blend: [u64; 8] = std::array::from_fn(|i| {
        if i >= key.colors.len() {
            0
        } else {
            raster::blend_equation(
                raw_color & (1 << i) != 0,
                graphics.blend(i).unwrap_or(BLEND) & !7,
            )
        }
    });
    let mut payload = Vec::new();
    let put = |v: u32, out: &mut Vec<u8>| out.extend_from_slice(&v.to_le_bytes());
    put(links.len() as u32, &mut payload);
    for link in links {
        payload.extend_from_slice(&link.publish(root)?);
    }
    for v in [
        primitive,
        key.stages[3].is_some() as u32,
        samples.as_raw(),
        negative as u32,
        raw_mask,
        raw_coverage as u32,
    ] {
        put(v, &mut payload);
    }
    for v in raw_blend {
        payload.extend_from_slice(&v.to_le_bytes());
    }
    for v in [raw_color, raw_channel_mask, raw_polygon] {
        put(v, &mut payload);
    }
    payload.extend_from_slice(&raw_depth_stencil.to_le_bytes());
    for v in stencil_values
        .into_iter()
        .flatten()
        .chain(graphics.depth_bias().unwrap_or_default().map(f32::to_bits))
        .chain(graphics.blend_color().unwrap_or_default().map(f32::to_bits))
        .chain([
            raw_clamp as u32,
            raw_discard as u32,
            restart as u32,
            graphics.line_width().unwrap_or(1.).to_bits(),
            0,
            key.colors.len() as u32,
        ])
        .chain(key.colors.iter().map(|f| f.as_raw() as u32))
        .chain([
            f.depth.as_raw() as u32,
            f.stencil.as_raw() as u32,
            fetch.bindings.len() as u32,
        ])
        .chain(fetch.bindings.iter().flatten().copied())
        .chain([fetch.attributes.len() as u32])
        .chain(fetch.attributes.iter().flatten().copied())
        .chain([f.rate.as_raw() as u32])
    {
        put(v, &mut payload);
    }
    let version = if let Some(bounds) = graphics
        .depth_bounds()
        .flatten()
        .filter(|_| f.depth != vk::Format::UNDEFINED)
    {
        for word in bounds {
            put(word, &mut payload);
        }
        DRAW_BOUNDED
    } else {
        DRAW
    };
    let digest = n::preparation_digest(&payload);
    let name = recipe_name(&digest);
    let directory = root.join("nvn-device-graphics");
    let path: PathBuf = directory.join(format!("native-{name}.pipeline"));
    let existed = path.exists();
    if !existed {
        let mut record = Vec::with_capacity(40 + payload.len());
        record.extend_from_slice(version);
        record.extend_from_slice(&digest);
        record.extend_from_slice(&payload);
        n::publish_preparation_record(&path, &record).map_err(fault)?;
    }
    Ok(Some(Observation {
        identity: digest,
        name,
        existed,
    }))
}

fn recipe_name(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

struct Reader<'a>(&'a [u8]);
impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], BootFault> {
        let (data, rest) = self.0.split_at_checked(N).ok_or_else(malformed)?;
        self.0 = rest;
        Ok(data.try_into().unwrap())
    }
    fn words<const N: usize>(&mut self) -> Result<[u32; N], BootFault> {
        let mut words = [0; N];
        for v in &mut words {
            *v = self.word()?;
        }
        Ok(words)
    }
    fn word(&mut self) -> Result<u32, BootFault> {
        Ok(u32::from_le_bytes(self.take()?))
    }
    fn long(&mut self) -> Result<u64, BootFault> {
        Ok(u64::from_le_bytes(self.take()?))
    }
    fn format(&mut self) -> Result<vk::Format, BootFault> {
        Ok(vk::Format::from_raw(self.word()? as i32))
    }
    fn count(&mut self, limit: u32) -> Result<u32, BootFault> {
        let count = self.word()?;
        if count > limit {
            return Err(malformed());
        }
        Ok(count)
    }
    fn boolean(&mut self) -> Result<bool, BootFault> {
        match self.word()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(malformed()),
        }
    }
}

fn malformed() -> BootFault {
    fault("malformed retained NVN graphics recipe")
}
