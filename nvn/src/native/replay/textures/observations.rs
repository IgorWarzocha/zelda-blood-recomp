//! Bounded source/consumer observations; these records grant no reuse authority.
use super::*;
use crate::native::DeviceSession;
use crate::native::virtual_pool::Span;

const MAX_COPY_PARTS: usize = 32;

pub(super) fn texture_use_start() -> Option<u64> {
    platform::frame_trace::event_enabled("texture_use").then(platform::frame_trace::now_ns)
}

impl Executor {
    pub(super) fn trace_texture_use(
        &self,
        started: Option<u64>,
        requested: u64,
        owner: u64,
        read_only: bool,
        result: &Result<(u64, v::Format, v::Extent3D), Error>,
    ) {
        let Some(started) = started else { return };
        let ns = platform::frame_trace::now_ns().saturating_sub(started);
        let native = self.memory.images.get(&owner);
        let image = native.map(|t| (t.id, t.image_generation));
        let (route, backing, version) = match native {
            Some(t) if t.resident.is_some() => {
                ("resident", t.resident.as_ref().map(|r| r.backing), None)
            }
            Some(t) if t.gpu_source.is_some() => {
                let (s, v, _, _, _) = t.gpu_source.as_ref().unwrap().retained_source();
                ("buffer", Some(s), Some(v))
            }
            Some(t) if t.source.is_some() => {
                let s = t.source.as_ref().unwrap();
                ("capture", Some(s.backing()), Some(s.retained_version()))
            }
            _ => ("unknown", None, None),
        };
        let backing = backing.map(|s| (s.serial, s.offset, s.size, s.cpu_address.is_some()));
        let dependency = result.as_ref().err().and_then(|e| e.replay_dependency());
        platform::frame_trace::event(
            "texture_use",
            format_args!(
                "command={:?} requested={requested} owner={owner} read_only={read_only} ok={} service_ns={ns} route={route} image={image:?} backing={backing:?} retained_version={version:?} dependency={dependency:?}",
                self.command_cursor,
                result.is_ok()
            ),
        );
    }
}

pub(in crate::native::replay::textures) struct Handoff {
    serial: u64,
    image: u64,
    generation: u64,
    backing: Span,
    buffer: u64,
    copied: u64,
    complete_texels: Option<bool>,
    protected: bool,
    pinned: bool,
}

struct Lineage {
    buffer: Option<u64>,
    version: Option<u64>,
    copies: Option<Vec<(u64, u64, u64, u64)>>,
}

impl Lineage {
    fn observe(executor: &Executor, runtime: &DeviceSession, backing: Option<Span>) -> Self {
        let Some(backing) = backing else {
            return Self {
                buffer: None,
                version: None,
                copies: None,
            };
        };
        Self {
            buffer: executor
                .memory
                .pools
                .get(&backing.serial)
                .map(|pool| pool.id),
            version: runtime
                .native_content_version(backing.serial, backing.offset, backing.size)
                .ok(),
            copies: executor.gpu_source_copies(backing).ok(),
        }
    }

    fn parts(&self) -> Option<&[(u64, u64, u64, u64)]> {
        self.copies
            .as_deref()
            .map(|parts| &parts[..parts.len().min(MAX_COPY_PARTS)])
    }

    fn omitted(&self) -> Option<usize> {
        self.copies
            .as_ref()
            .map(|parts| parts.len().saturating_sub(MAX_COPY_PARTS))
    }
}

impl Executor {
    pub(in crate::native::replay::textures) fn begin_image_buffer_observation(
        &mut self,
        serial: u64,
        backing: Span,
        buffer: u64,
        description: layout::TexDesc,
        allocation: layout::Layout,
        coverage: &[std::ops::Range<usize>],
    ) -> Option<Box<Handoff>> {
        if !platform::frame_trace::event_enabled("image_buffer_commit") {
            return None;
        }
        let native = self.memory.images.get(&serial)?;
        let (image, generation) = (native.id, native.image_generation);
        let complete_texels = self
            .full_texture_coverage(serial, description, allocation)
            .ok()
            .map(|full| full.as_ref() == coverage);
        Some(Box::new(Handoff {
            serial,
            image,
            generation,
            backing,
            buffer,
            copied: coverage.iter().map(|range| range.len() as u64).sum(),
            complete_texels,
            protected: self.operation_textures.contains(&serial),
            pinned: self.operation_textures.residency_pinned(serial),
        }))
    }

    pub(in crate::native::replay::textures) fn commit_image_buffer_observation(
        &self,
        runtime: &DeviceSession,
        observation: Option<Box<Handoff>>,
    ) {
        if !platform::frame_trace::event_enabled("image_buffer_commit") {
            return;
        }
        let Some(source) = observation else {
            return;
        };
        let lineage = Lineage::observe(self, runtime, Some(source.backing));
        platform::frame_trace::tail(
            "image_buffer_commit",
            format_args!(
                "command={:?} source_serial={} source_image={} source_generation={} backing={:?} destination_buffer={} copied_bytes={} complete_texels={:?} operation_protected={} residency_pinned={} current_buffer={:?} native_version={:?} copy_lineage={:?} copy_lineage_omitted={:?} observation_only=true recording_not_completion=true",
                self.command_cursor,
                source.serial,
                source.image,
                source.generation,
                source.backing,
                source.buffer,
                source.copied,
                source.complete_texels,
                source.protected,
                source.pinned,
                lineage.buffer,
                lineage.version,
                lineage.parts(),
                lineage.omitted(),
            ),
        );
    }

    pub(in crate::native::replay::textures) fn observe_view_admitted(
        &self,
        runtime: &DeviceSession,
        (requested, owner): (u64, u64),
        (storage, attachment, overwrite, write): (bool, bool, bool, bool),
        result: &Result<(u64, v::Format, v::Extent3D), Error>,
    ) {
        if !platform::frame_trace::event_enabled("image_view_admitted") {
            return;
        }
        let Ok((view, _, _)) = result else {
            return;
        };
        let native = self.memory.images.get(&owner);
        let backing = native.and_then(|texture| {
            texture
                .resident
                .as_ref()
                .map(|resident| resident.backing)
                .or_else(|| texture.source_backing())
        });
        let lineage = Lineage::observe(self, runtime, backing);
        let specification = native.and_then(|texture| {
            texture
                .views
                .values()
                .find(|cached| cached.id == *view)
                .map(|cached| &cached.specification)
        });
        let route = native.map(|texture| {
            if texture.resident.is_some() {
                "resident"
            } else if texture.gpu_source.is_some() {
                "buffer-source"
            } else if texture.source.is_some() {
                "canonical-source"
            } else {
                "unproved-source"
            }
        });
        platform::frame_trace::tail(
            "image_view_admitted",
            format_args!(
                "command={:?} requested_serial={requested} owner_serial={owner} image={:?} image_generation={:?} view={view} storage={storage} attachment={attachment} overwrite={overwrite} write={write} source_route={route:?} pending_canonical={:?} backing={backing:?} current_buffer={:?} native_version={:?} copy_lineage={:?} copy_lineage_omitted={:?} view_format={:?} view_kind={:?} view_aspect={:?} view_subresources={:?} observation_only=true recording_not_completion=true",
                self.command_cursor,
                native.map(|texture| texture.id),
                native.map(|texture| texture.image_generation),
                native.map(|texture| texture.progress.pending()),
                lineage.buffer,
                lineage.version,
                lineage.parts(),
                lineage.omitted(),
                specification.map(|view| view.format.as_raw()),
                specification.map(|view| view.kind.as_raw()),
                specification.map(|view| view.aspect.as_raw()),
                specification.map(|view| [
                    view.base_level,
                    view.levels,
                    view.base_layer,
                    view.layers
                ]),
            ),
        );
    }
}
