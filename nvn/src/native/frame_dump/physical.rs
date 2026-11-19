//! Selected physical-input policy; replay owns all GPU copies and their lifetime.
use crate::native::DeviceSession;
use crate::native::{Error, provenance::Command, replay::storage_fault::BindingCapture};
use std::fmt::Write as _;
mod memory;

#[derive(Default)]
pub(in crate::native) struct Constants {
    enabled: bool,
    bindings: Vec<(u8, vk::BufferReadback, Option<u64>)>,
    binding_capture: Option<Box<BindingCapture>>,
    memory_enabled: bool,
    memory: memory::Memory,
}

impl Constants {
    pub(in crate::native) fn capturing(&self) -> bool {
        self.enabled
    }

    pub(in crate::native) fn exact_prefix(
        &self,
        bank: u8,
        bytes: u64,
    ) -> Result<(vk::BufferReadback, Option<u64>), Error> {
        let mut matches = self.bindings.iter().filter(|&&(slot, _, _)| slot == bank);
        match (matches.next(), matches.next()) {
            (Some(&(_, mut binding, guest)), None) if binding.size >= bytes => {
                binding.size = bytes;
                Ok((binding, guest))
            }
            _ => Err(Error::FrameDump(format!(
                "compute input C{bank} has no unique admitted {bytes}-byte prefix"
            ))),
        }
    }

    pub(in crate::native) fn new(runtime: &DeviceSession, source: [u8; 32]) -> Self {
        Self {
            enabled: runtime
                .frame_dump
                .as_ref()
                .is_some_and(|dump| dump.capture_producer_inputs_pending()),
            memory_enabled: runtime.frame_dump.as_ref().is_some_and(|dump| {
                dump.operation_pending() || dump.capture_producer_source(source)
            }),
            ..Self::default()
        }
    }

    pub(in crate::native) fn retain_bindings(
        &mut self,
        capture: impl FnOnce() -> Option<BindingCapture>,
    ) {
        if self.enabled {
            self.binding_capture = capture().map(Box::new);
        }
    }

    pub(in crate::native) fn memory_source(&mut self, physical: u64, binding: (u64, u64, u64)) {
        if self.memory_enabled {
            self.memory.source(physical, binding);
        }
    }

    pub(in crate::native) fn memory_prefixes(
        &mut self,
        runtime: &DeviceSession,
        spans: &[shader::native::MemorySpan],
        targets: &[(u8, u64, u64)],
    ) -> Result<(), Error> {
        if self.memory_enabled {
            self.memory.resolve(runtime, spans, targets, "ssbo")?;
        }
        Ok(())
    }

    pub(in crate::native) fn graphics_memory(
        &mut self,
        runtime: &DeviceSession,
        program: u64,
        stage: usize,
        spans: &[shader::native::MemorySpan],
    ) -> Result<(), Error> {
        use std::fmt::Write as _;
        if !runtime
            .frame_dump
            .as_ref()
            .is_some_and(|dump| dump.operation_pending())
        {
            return Ok(());
        }
        let roots = runtime.queued_native_roots(program, stage)?;
        let targets: Vec<_> = roots.iter()
            .filter(|root| (root.captured_cpu || root.declared) && root.access & shader::native::ACCESS_READ != 0)
            .filter_map(|root| root.range)
            .take(16).enumerate()
            .map(|(slot, range)| {
                let _ = writeln!(self.memory.metadata, "queued_global_root slot={slot} guest_base={:#x} declared_extent={} prefix_limit=1024", range.address, range.size);
                (slot as u8, range.address, range.size.min(1024))
            }).collect();
        self.memory
            .resolve(runtime, spans, &targets, "global-root")?;
        if roots.len() > 16 || targets.is_empty() {
            self.memory.complete = false;
            let _ = writeln!(
                self.memory.metadata,
                "global_root_prefixes=INCOMPLETE roots={} captured_targets={} max_roots=16",
                roots.len(),
                targets.len()
            );
        }
        Ok(())
    }

    pub(in crate::native) fn external(
        &mut self,
        bank: usize,
        buffer: u64,
        offset: u64,
        bytes: u32,
        guest: Option<u64>,
    ) {
        if self.enabled {
            self.bindings.push((
                bank as u8,
                vk::BufferReadback {
                    buffer,
                    offset,
                    size: u64::from(bytes).min(4096),
                },
                guest,
            ));
        }
    }

    pub(in crate::native) fn internal(
        &mut self,
        buffer: u64,
        address: u64,
        bytes: u64,
        root: &shader::native::RootState,
    ) {
        if !self.enabled {
            return;
        }
        for (bank, constant) in root.constants.iter().enumerate() {
            if constant.bytes != 0
                && constant
                    .address
                    .checked_sub(address)
                    .is_some_and(|offset| offset < bytes)
            {
                self.external(
                    bank,
                    buffer,
                    constant.address - address,
                    constant.bytes,
                    None,
                );
            }
        }
    }
}

pub(in crate::native) struct Stage<'a> {
    pub identity: [u8; 32],
    pub stage: shader::native::Stage,
    pub state: u64,
    pub constants: &'a Constants,
}

pub(in crate::native) struct Plan {
    pub requests: Vec<(String, vk::BufferReadback)>,
    pub bytes: u64,
    pub pipeline: u64,
    pub metadata: String,
    pub prefixes_complete: bool,
}

impl Plan {
    fn binding_metadata(stages: &[Stage<'_>]) -> String {
        let mut output = String::new();
        for stage in stages {
            if let Some(capture) = &stage.constants.binding_capture {
                capture.append(&mut output, stage.stage, stage.identity, stage.state);
            } else {
                let _ = writeln!(
                    output,
                    "stage_bound_context stage={:?} source={:02x?} root_state={} bound_context=UNAVAILABLE reason=not_retained_for_prepared_attempt",
                    stage.stage, stage.identity, stage.state
                );
            }
        }
        output
    }

    fn stage_requests(stages: &[Stage<'_>], compute: bool) -> Vec<(String, vk::BufferReadback)> {
        let mut requests = Vec::new();
        for stage in stages {
            let source: String = stage.identity.iter().map(|b| format!("{b:02x}")).collect();
            let label = format!("stage-{}-{source}", stage.stage.nvn_index());
            requests.push((
                format!("{label}-root"),
                vk::BufferReadback {
                    buffer: stage.state,
                    offset: 0,
                    size: (shader::native::ROOT_WORDS * 4) as u64,
                },
            ));
            for &(bank, mut request, _) in &stage.constants.bindings {
                if compute && bank != 0 {
                    continue;
                }
                if compute {
                    request.size = request.size.min(128);
                }
                requests.push((format!("{label}-cbuf{bank}"), request));
            }
            requests.extend(
                stage
                    .constants
                    .memory
                    .requests
                    .iter()
                    .map(|(name, request)| (format!("{label}-{name}"), *request)),
            );
        }
        requests
    }

    fn byte_size(requests: &[(String, vk::BufferReadback)]) -> Result<u64, Error> {
        let bytes = requests.iter().try_fold(0u64, |sum, (_, request)| {
            sum.checked_add(request.size).ok_or(Error::Argument)
        })?;
        if bytes == 0 || bytes > 256 * 1024 || requests.len() > 80 {
            return Err(Error::FrameDump(format!(
                "selected physical input bounds exceeded bytes={bytes} requests={}",
                requests.len()
            )));
        }
        Ok(bytes)
    }

    pub(in crate::native) fn from_compute(
        runtime: &DeviceSession,
        stage: Stage<'_>,
        pipeline: u64,
        command: Option<Command>,
        groups: [u32; 3],
        indirect: Option<&vk::graphics::IndirectBuffer>,
    ) -> Result<Option<Self>, Error> {
        if stage.stage != shader::native::Stage::Compute
            || !runtime.frame_dump.as_ref().is_some_and(|dump| {
                dump.target.is_none() && dump.capture_producer_source(stage.identity)
            })
        {
            return Ok(None);
        }
        let requests = Self::stage_requests(std::slice::from_ref(&stage), true);
        Ok(Some(Self {
            prefixes_complete: stage.constants.memory.complete
                && stage
                    .constants
                    .bindings
                    .iter()
                    .any(|&(bank, request, _)| bank == 0 && request.size >= 128),
            bytes: Self::byte_size(&requests)?,
            requests,
            pipeline,
            metadata: format!(
                "physical_compute_inputs_v1 pipeline={pipeline} source={:02x?} producer_command={command:#x?} epoch={:?} direct_groups_hint={groups:?} indirect={indirect:?} root_words={} cbuf0_prefix_limit=128 ssbo_prefix_limit=65536 slots=1,2,3\n{}\n{}",
                stage.identity,
                runtime.active_replay_epoch()?,
                shader::native::ROOT_WORDS,
                stage.constants.memory.metadata,
                Self::binding_metadata(std::slice::from_ref(&stage))
            ),
        }))
    }

    pub(in crate::native) fn from_draw(
        runtime: &DeviceSession,
        stages: &[Stage<'_>],
        packet: &vk::graphics::DrawPacket<'_>,
        color_formats: &[vk::graphics::api::Format],
        command: Option<Command>,
        state: impl FnOnce() -> String,
    ) -> Result<Option<Self>, Error> {
        if !stages.iter().any(|stage| {
            stage.stage == shader::native::Stage::Fragment
                && runtime.frame_dump.as_ref().is_some_and(|dump| {
                    dump.capture_producer_source(stage.identity)
                        && dump
                            .target
                            .as_ref()
                            .is_none_or(|target| target.matches(packet.area, color_formats))
                })
        }) {
            return Ok(None);
        }
        let mut requests = Self::stage_requests(stages, false);
        let mut vertex_bytes = 0;
        for vertex in packet.vertices {
            let size = vertex.size.min(64 * 1024 - vertex_bytes);
            if size == 0 {
                continue;
            }
            vertex_bytes += size;
            requests.push((
                format!("vertex-binding-{}", vertex.binding),
                vk::BufferReadback {
                    buffer: vertex.buffer,
                    offset: vertex.offset,
                    size,
                },
            ));
        }
        if let Some(index) = &packet.index {
            requests.push((
                "index".into(),
                vk::BufferReadback {
                    buffer: index.buffer,
                    offset: index.offset,
                    size: index.size.min(4096),
                },
            ));
        }
        if let Some(indirect) = &packet.indirect {
            requests.push((
                "indirect".into(),
                vk::BufferReadback {
                    buffer: indirect.buffer,
                    offset: indirect.offset,
                    size: 20,
                },
            ));
        }
        let bytes = Self::byte_size(&requests)?;
        Ok(Some(Self {
            prefixes_complete: stages.iter().all(|stage| {
                stage.constants.memory.metadata.is_empty() || stage.constants.memory.complete
            }),
            requests,
            bytes,
            pipeline: packet.pipeline,
            metadata: format!(
                "physical_draw_inputs_v1 pipeline={} producer_command={command:#x?} epoch={:?} root_bank_prefix_limit=4096 vertex_prefix_total_limit=65536 index_prefix_limit=4096\ncolor_formats={color_formats:?} area={:?} viewport={:?} scissor={:?} count={} instances={} first={} vertex_offset={} first_instance={} index_kind={:?} indirect_gpu_counts={}\n{}\n",
                packet.pipeline,
                runtime.active_replay_epoch()?,
                packet.area,
                packet.viewport,
                packet.scissor,
                packet.count,
                packet.instances,
                packet.first,
                packet.vertex_offset,
                packet.first_instance,
                packet.index.as_ref().map(|i| i.kind),
                packet.indirect.is_some(),
                format!(
                    "{}\n{}\n{}",
                    state(),
                    stages
                        .iter()
                        .map(|stage| format!(
                            "stage={} {}",
                            stage.stage.nvn_index(),
                            stage.constants.memory.metadata
                        ))
                        .collect::<String>(),
                    Self::binding_metadata(stages)
                )
            ),
        }))
    }
}
