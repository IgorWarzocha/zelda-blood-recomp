//! One selected forward HDR/depth pair, immediately before its first sampled
//! consumer. This is an explicit physical readback, not timing acceptance.
use crate::native::DeviceSession;
mod canonical;
mod uniforms;
use super::*;
use crate::native::{replay::Executor, texture_layout};
pub(in crate::native) use canonical::WorldReadback;
use std::os::unix::fs::DirBuilderExt;
use vk::graphics::{self as g, api as v};

const MAX_PIXELS: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
struct Image {
    serial: u64,
    gpu: u64,
    desc: texture_layout::TexDesc,
}

#[derive(Clone, Debug)]
struct Pair {
    color: Image,
    depth: Image,
    material: shader::CacheKey,
    last_writer: u64,
}

pub(super) struct World {
    path: PathBuf,
    metadata: File,
    keys: Vec<shader::CacheKey>,
    uniforms: HashSet<shader::CacheKey>,
    pair: Option<Pair>,
    done: bool,
    canonical: std::sync::Arc<std::sync::Mutex<canonical::Canonical>>,
}

impl World {
    pub(super) fn from_env(trigger: bool, read_images: bool) -> Result<Option<Self>, Error> {
        let Some(value) = std::env::var_os("ZELDA_GPU_AUDIT_WORLD_KEYS") else {
            return Ok(None);
        };
        let path = std::env::var_os("ZELDA_GPU_AUDIT_PATH").ok_or_else(|| {
            Error::Unsupported("world boundary capture requires GPU audit path".into())
        })?;
        if !trigger || read_images {
            return Err(Error::Unsupported(
                "world boundary capture requires a fresh trigger and READ_IMAGES=0; no sampled-image sweep".into(),
            ));
        }
        let value = value.to_str().ok_or(Error::Argument)?;
        let mut keys = Vec::new();
        for text in value.split(',') {
            if text.len() != 64 || !text.bytes().all(|c| c.is_ascii_hexdigit()) || keys.len() == 2 {
                return Err(Error::Unsupported(
                    "WORLD_KEYS must select one or two exact 64-hex native fragment source identities".into(),
                ));
            }
            let mut key = [0; 32];
            for (i, byte) in key.iter_mut().enumerate() {
                *byte =
                    u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).map_err(|_| Error::Argument)?;
            }
            let key = shader::CacheKey::from(key);
            if keys.contains(&key) {
                return Err(Error::Argument);
            }
            keys.push(key);
        }
        let mut path = path;
        path.push(".world");
        let path = PathBuf::from(path);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|e| {
                Error::Unsupported(format!("world boundary create-new directory {path:?}: {e}"))
            })?;
        let metadata = OpenOptions::new()
            .append(true)
            .create_new(true)
            .mode(0o600)
            .open(path.join("metadata.txt"))
            .map_err(|e| Error::Unsupported(format!("world boundary metadata: {e}")))?;
        let canonical = std::sync::Arc::new(std::sync::Mutex::new(canonical::Canonical::new(
            &path, &metadata,
        )?));
        let mut world = Self {
            path,
            metadata,
            keys,
            uniforms: HashSet::new(),
            pair: None,
            done: false,
            canonical,
        };
        world.note(format!("world-boundary-v1 selected_native_fragment_sources={:?} max_pixels={MAX_PIXELS} uniform_prefix_limit=4096 uniform_source=immutable_queued_CPU_only images=one_B10G11R11_UFLOAT_and_matching_D32_SFLOAT extra_physical_readback=true timing_acceptance=false\nSTATUS armed; no target or completion established", world.keys))?;
        Ok(Some(world))
    }

    fn note(&mut self, text: String) -> Result<(), Error> {
        writeln!(self.metadata, "{text}")
            .map_err(|e| Error::Unsupported(format!("world boundary metadata write: {e}")))
    }

    fn save(&self, name: &str, bytes: &[u8]) -> Result<(), Error> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.path.join(name))
            .map_err(|e| Error::Unsupported(format!("world boundary create-new {name}: {e}")))?;
        file.write_all(bytes)
            .map_err(|e| Error::Unsupported(format!("world boundary write {name}: {e}")))
    }
}

impl Audit {
    fn world_enabled(&self) -> bool {
        self.world.as_ref().is_some_and(|world| {
            !world.done && !world.canonical.lock().is_ok_and(|sink| sink.complete())
        }) && self.scene_enabled()
    }
}

impl Executor {
    fn world_image(
        &self,
        runtime: &DeviceSession,
        view: u64,
        format: v::Format,
    ) -> Result<Image, Error> {
        let (&serial, texture) = self
            .memory
            .images
            .iter()
            .find(|(_, t)| t.views.values().any(|v| v.id == view))
            .ok_or_else(|| {
                Error::Unsupported("world boundary target has no registered image owner".into())
            })?;
        let desc = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?
            .desc;
        // Only one mip/layer exists, so an attachment view cannot secretly
        // select a different subresource than these tightly packed downloads.
        if desc.target != 1
            || desc.depth != 1
            || desc.level_count() != 1
            || desc.samples > 1
            || texture_layout::format_info(desc.format)
                .map_err(|e| Error::Unsupported(format!("world boundary target format: {e:?}")))?
                .format
                != format
            || u64::from(desc.width) * u64::from(desc.height) > MAX_PIXELS
        {
            return Err(Error::Unsupported(format!(
                "world boundary unsupported exact target geometry/format: {desc:?}, format={format:?}"
            )));
        }
        Ok(Image {
            serial,
            gpu: texture.id,
            desc,
        })
    }

    pub(in crate::native::replay) fn audit_world_prepare_draw(
        &mut self,
        runtime: &DeviceSession,
        pipeline: u64,
        source: &shader::native::Source,
        color: Option<(u64, v::Format)>,
        depth: Option<(u64, v::Format)>,
    ) -> Result<(), Error> {
        if !self.audit.world_enabled()
            || source
                .info()
                .map_err(|error| Error::Unsupported(format!("native world source: {error:?}")))?
                .stage
                != shader::native::Stage::Fragment
            || !self
                .audit
                .world
                .as_ref()
                .unwrap()
                .keys
                .contains(&shader::CacheKey::from(source.identity()))
        {
            return Ok(());
        }
        let (
            Some((color, v::Format::B10G11R11_UFLOAT_PACK32)),
            Some((depth, v::Format::D32_SFLOAT)),
        ) = (color, depth)
        else {
            return Ok(());
        };
        let color = self.world_image(runtime, color, v::Format::B10G11R11_UFLOAT_PACK32)?;
        let depth = self.world_image(runtime, depth, v::Format::D32_SFLOAT)?;
        if (color.desc.width, color.desc.height) != (depth.desc.width, depth.desc.height) {
            return Err(Error::Unsupported(
                "world boundary HDR/depth extents differ".into(),
            ));
        }
        let world = self.audit.world.as_mut().unwrap();
        if let Some(pair) = &world.pair {
            if pair.color.serial != color.serial || pair.depth.serial != depth.serial {
                // The first selected forward target is the one observation.
                return Ok(());
            }
        } else {
            let pair = Pair {
                color,
                depth,
                material: source.identity().into(),
                last_writer: pipeline,
            };
            world.note(format!("target-selected {pair:?}"))?;
            world.pair = Some(pair);
        }
        self.audit_world_uniforms(runtime, pipeline, source)
    }

    pub(in crate::native::replay) fn audit_world_drawn(
        &mut self,
        pipeline: u64,
        color: Option<u64>,
        depth: Option<u64>,
    ) {
        if !self.audit.world_enabled() {
            return;
        }
        let Some(pair) = self.audit.world.as_mut().and_then(|w| w.pair.as_mut()) else {
            return;
        };
        if let Some((_, texture)) = self.memory.images.iter().find(|(serial, t)| {
            (**serial == pair.color.serial || t.id == pair.color.gpu)
                && t.views.values().any(|v| Some(v.id) == color)
        }) {
            pair.color.gpu = texture.id;
            pair.last_writer = pipeline;
        }
        if let Some((_, texture)) = self.memory.images.iter().find(|(serial, t)| {
            (**serial == pair.depth.serial || t.id == pair.depth.gpu)
                && t.views.values().any(|v| Some(v.id) == depth)
        }) {
            pair.depth.gpu = texture.id;
        }
    }

    pub(in crate::native::replay) fn audit_world_consumer<'a>(
        &mut self,
        runtime: &DeviceSession,
        sampled: impl Iterator<Item = &'a g::ImageBinding>,
        mut written_views: impl Iterator<Item = u64>,
        consumer: impl FnOnce() -> String,
    ) -> Result<(), Error> {
        if !self.audit.world_enabled() {
            return Ok(());
        }
        let Some(mut pair) = self.audit.world.as_ref().and_then(|w| w.pair.clone()) else {
            return Ok(());
        };
        let owns = |view| {
            self.memory.images.iter().any(|(serial, t)| {
                (*serial == pair.color.serial || t.id == pair.color.gpu)
                    && t.views.values().any(|v| v.id == view)
            })
        };
        let sampled_owner = sampled.filter_map(|b| b.view).find_map(|view| {
            self.memory
                .images
                .iter()
                .find(|(serial, t)| {
                    (**serial == pair.color.serial || t.id == pair.color.gpu)
                        && t.views.values().any(|v| v.id == view)
                })
                .map(|(&serial, t)| (serial, t.id))
        });
        let Some((sampled_serial, sampled_gpu)) = sampled_owner else {
            return Ok(());
        };
        if written_views.any(owns) {
            return Ok(());
        }
        // Canonical aliasing/retirement can replace the native allocation
        // while preserving the registered logical image. Capture its current
        // owner, never an obsolete native ID from the first material draw.
        pair.color.gpu = sampled_gpu;
        pair.depth.gpu = self
            .memory
            .images
            .values()
            .find(|t| t.id == pair.depth.gpu)
            .or_else(|| self.memory.images.get(&pair.depth.serial))
            .ok_or_else(|| {
                Error::Unsupported("world depth owner retired before HDR sampled consumer".into())
            })?
            .id;
        let consumer = consumer();
        let started = Instant::now();
        let requests = [
            g::TextureReadback {
                image: pair.color.gpu,
                level: 0,
                layer: 0,
                aspect: v::ImageAspectFlags::COLOR,
            },
            g::TextureReadback {
                image: pair.depth.gpu,
                level: 0,
                layer: 0,
                aspect: v::ImageAspectFlags::DEPTH,
            },
        ];
        // Own the copy in the same replay prefix and bind all queued fault /
        // canonical tickets before waiting. Never publish captured pixels from
        // a prefix whose guest storage accesses failed their physical verdicts.
        let recorded = self
            .gpu
            .record_texture_readbacks(&requests)
            .map_err(Error::Renderer)?;
        self.finish_replay_recording()?;
        let ticket = self
            .gpu
            .submitted_batch()
            .ok_or(Error::Argument)?
            .bind_readback(recorded)
            .map_err(Error::Renderer)?;
        let completed = self
            .gpu
            .wait_submitted(ticket.submitted())
            .map_err(Error::Renderer)?;
        self.validate_storage_faults(runtime, &completed)?;
        let images = ticket.read(&completed).map_err(Error::Renderer)?;
        let [color, depth] = images.as_slice() else {
            return Err(Error::Argument);
        };
        let expected = u64::from(pair.color.desc.width) * u64::from(pair.color.desc.height) * 4;
        if color.len() as u64 != expected || depth.len() as u64 != expected {
            return Err(Error::Argument);
        }
        let world = self.audit.world.as_mut().unwrap();
        world.save("forward-hdr-b10g11r11.bin", color)?;
        world.save("forward-depth-d32.bin", depth)?;
        world.note(format!("STATUS complete-before-first-sampled-consumer consumer={consumer} pair={pair:?} last_writer_pipeline={} selected_material={:?} color_serial={} consumer_color_owner_serial={sampled_serial} depth_serial={} captured_uniform_keys={:?} hdr_bytes={} depth_bytes={} extra_readback_us={} raw_pixels=tightly_packed_row_major_native_little_endian no_canonical_publication=true",pair.last_writer,pair.material,pair.color.serial,pair.depth.serial,world.uniforms,color.len(),depth.len(),started.elapsed().as_micros()))?;
        world.done = true;
        eprintln!(
            "nvn: world boundary capture complete path={:?}; one HDR/depth pair, extra readback; not performance acceptance",
            world.path
        );
        Ok(())
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if !self.done && !self.canonical.lock().is_ok_and(|sink| sink.complete()) {
            let message = format!(
                "STATUS incomplete target={:?} captured_uniform_keys={:?}; no complete forward boundary observation",
                self.pair, self.uniforms
            );
            if let Err(error) = self.note(message) {
                eprintln!("nvn: world boundary incomplete metadata write failed: {error:?}");
            }
            eprintln!(
                "nvn: world boundary capture INCOMPLETE path={:?}; target or sampled consumer not reached",
                self.path
            );
        }
    }
}
