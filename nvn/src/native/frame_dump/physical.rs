//! Selected physical-input policy; replay owns all GPU copies and their lifetime.
use crate::native::{Error, Runtime, provenance::Command};

#[derive(Default)]
pub(in crate::native) struct Constants {
    enabled: bool,
    bindings: Vec<(u8, vk::BufferReadback)>,
}

impl Constants {
    pub(in crate::native) fn new(runtime: &Runtime) -> Self {
        Self {
            enabled: runtime
                .frame_dump
                .as_ref()
                .is_some_and(|dump| dump.capture_producer_inputs_pending()),
            ..Self::default()
        }
    }

    pub(in crate::native) fn external(
        &mut self,
        bank: usize,
        buffer: u64,
        offset: u64,
        bytes: u32,
    ) {
        if self.enabled {
            self.bindings.push((
                bank as u8,
                vk::BufferReadback {
                    buffer,
                    offset,
                    size: u64::from(bytes).min(4096),
                },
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
                self.external(bank, buffer, constant.address - address, constant.bytes);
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
}

impl Plan {
    pub(in crate::native) fn from_draw(
        runtime: &Runtime,
        stages: &[Stage<'_>],
        packet: &vk::graphics::DrawPacket<'_>,
        command: Option<Command>,
        state: impl FnOnce() -> String,
    ) -> Result<Option<Self>, Error> {
        if !stages.iter().any(|stage| {
            stage.stage == shader::native::Stage::Fragment
                && runtime
                    .frame_dump
                    .as_ref()
                    .is_some_and(|dump| dump.capture_producer_source(stage.identity))
        }) {
            return Ok(None);
        }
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
            requests.extend(
                stage
                    .constants
                    .bindings
                    .iter()
                    .map(|&(bank, request)| (format!("{label}-cbuf{bank}"), request)),
            );
        }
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
        let bytes = requests.iter().try_fold(0u64, |sum, (_, request)| {
            sum.checked_add(request.size).ok_or(Error::Argument)
        })?;
        if bytes == 0 || bytes > 256 * 1024 || requests.len() > 80 {
            return Err(Error::FrameDump(format!(
                "selected physical draw input bounds exceeded bytes={bytes} requests={}",
                requests.len()
            )));
        }
        Ok(Some(Self {
            requests,
            bytes,
            pipeline: packet.pipeline,
            metadata: format!(
                "physical_draw_inputs_v1 pipeline={} producer_command={command:#x?} epoch={:?} root_bank_prefix_limit=4096 vertex_prefix_total_limit=65536 index_prefix_limit=4096\narea={:?} viewport={:?} scissor={:?} count={} instances={} first={} vertex_offset={} first_instance={} index_kind={:?} indirect_gpu_counts={}\n{}\n",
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
                state()
            ),
        }))
    }
}
