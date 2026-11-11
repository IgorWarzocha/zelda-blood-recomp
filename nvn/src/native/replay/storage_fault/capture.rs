//! Selected real compute inputs, copied immediately before their own dispatch.
//! ZELDA_GPU_STORAGE_FAULT_CAPTURE=<stable InputId>@<private directory> captures
//! SSBO slot 0, prepared UBO slot 3 and any indirect launch arguments. Every
//! matching dispatch gets its own immutable ticket; only a fault saves files.
use super::{Check, Error, Executor, Runtime};
use std::path::PathBuf;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering},
};

const MAX_INPUT_BYTES: u64 = 16 * 1024 * 1024;

struct Config {
    input: String,
    directory: PathBuf,
}

fn config() -> Result<Option<&'static Config>, Error> {
    static CONFIG: OnceLock<Result<Option<Config>, String>> = OnceLock::new();
    CONFIG.get_or_init(|| {
        let Some(value) = std::env::var_os("ZELDA_GPU_STORAGE_FAULT_CAPTURE") else {
            return Ok(None);
        };
        let value = value.into_string().map_err(|_| "storage fault capture must be UTF-8")?;
        let (input, path) = value.split_once('@').ok_or("storage fault capture requires InputId@directory")?;
        if input.len() != 64 || !input.bytes().all(|b| b.is_ascii_hexdigit()) || path.is_empty() {
            return Err("storage fault capture requires one exact 64-digit InputId and nonempty directory".into());
        }
        Ok(Some(Config { input: input.to_ascii_lowercase(), directory: PathBuf::from(path) }))
    }).as_ref().map(|value| value.as_ref()).map_err(|error| Error::Unsupported(error.clone()))
}

#[derive(Debug)]
struct Input {
    label: &'static str,
    snapshot: vk::BufferReadback,
}

pub(super) struct Inputs {
    directory: PathBuf,
    operation: u64,
    metadata: String,
    inputs: Vec<Input>,
}

impl Inputs {
    pub(super) fn count(&self) -> usize {
        self.inputs.len()
    }

    pub(super) fn bytes(&self) -> u64 {
        self.inputs.iter().map(|input| input.snapshot.size).sum()
    }

    pub(super) fn requests(&self) -> impl Iterator<Item = vk::BufferReadback> + '_ {
        self.inputs.iter().map(|input| input.snapshot)
    }

    pub(super) fn save_fault(
        &self,
        error: &Error,
        latch: &[u8],
        ranges: &[&[u8]],
    ) -> Result<PathBuf, Error> {
        if ranges.len() != self.inputs.len()
            || self
                .inputs
                .iter()
                .zip(ranges)
                .any(|(input, bytes)| input.snapshot.size != bytes.len() as u64)
        {
            return Err(Error::Argument);
        }
        let path = self
            .directory
            .join(format!("{}-{}", std::process::id(), self.operation));
        let io_error = |error| {
            Error::Unsupported(format!(
                "storage fault input capture {}: {error}",
                path.display()
            ))
        };
        std::fs::create_dir_all(&self.directory).map_err(&io_error)?;
        // Never overwrite an older capture or silently replace a failed
        // dispatch with the first/last matching dispatch's different inputs.
        std::fs::create_dir(&path).map_err(&io_error)?;
        std::fs::write(path.join("fault.bin"), latch).map_err(&io_error)?;
        for (input, bytes) in self.inputs.iter().zip(ranges) {
            std::fs::write(path.join(format!("{}.bin", input.label)), bytes).map_err(&io_error)?;
        }
        let metadata = format!(
            "{}\ninputs={:#x?}\nfault={error:?}\nSTATUS complete same-dispatch pre-body GPU copies; guards failed, outputs/completion NOT published; not timing acceptance\n",
            self.metadata, self.inputs
        );
        // Completion marker is written last, after all exact byte ranges.
        std::fs::write(path.join("capture.txt"), metadata).map_err(io_error)?;
        Ok(path)
    }
}

fn bound(binding: u32, bindings: &[vk::BufferBinding]) -> Result<vk::BufferReadback, Error> {
    let binding = bindings
        .iter()
        .find(|b| b.binding == binding && b.element == 0)
        .ok_or(Error::Argument)?;
    Ok(vk::BufferReadback {
        buffer: binding.buffer,
        offset: binding.offset,
        size: binding.size,
    })
}

impl Executor {
    pub(in crate::native::replay) fn snapshot_storage_fault_inputs(
        &mut self,
        runtime: &Runtime,
        shader: &shader::TranslatedShader,
        bindings: &[vk::BufferBinding],
        check: &mut Option<Check>,
        transients: &mut Vec<u64>,
        pipeline: u64,
        program: u64,
        groups: [u32; 3],
        indirect: Option<vk::graphics::IndirectBuffer>,
    ) -> Result<(), Error> {
        let Some(config) = config()? else {
            return Ok(());
        };
        if config.input != format!("{:?}", shader.input_id) {
            return Ok(());
        }
        if !runtime.replay_recording {
            return Err(Error::Unsupported("storage fault input capture requires queued replay; no diagnostic synchronous fallback".into()));
        }
        let check = check.as_mut().ok_or_else(|| {
            Error::Unsupported("selected input has no guarded-storage fault verdict".into())
        })?;
        let storage = shader
            .storage_buffers
            .iter()
            .find(|r| r.slot == 0 && r.flags & shader::SSBO_GUARDED != 0)
            .ok_or(Error::Argument)?;
        let uniform = shader
            .uniform_buffers
            .iter()
            .find(|r| r.slot == 3)
            .ok_or(Error::Argument)?;
        let mut sources = vec![
            ("ssbo0", bound(u32::from(storage.binding), bindings)?),
            ("ubo3", bound(u32::from(uniform.binding), bindings)?),
        ];
        if let Some(args) = indirect {
            sources.push((
                "indirect",
                vk::BufferReadback {
                    buffer: args.buffer,
                    offset: args.offset,
                    size: 12,
                },
            ));
        }
        let total = sources.iter().try_fold(0u64, |total, (_, source)| {
            total.checked_add(source.size).ok_or(Error::Argument)
        })?;
        if total > MAX_INPUT_BYTES || sources.iter().any(|(_, source)| source.size == 0) {
            return Err(Error::Unsupported(format!(
                "selected storage fault inputs need {total} bytes, limit={MAX_INPUT_BYTES}; capture NOT armed"
            )));
        }
        let epoch = runtime.active_replay_epoch()?;
        let mut owners = Vec::new();
        if let Some(context) = &check.context {
            for candidate in &context.candidates {
                if candidate.slot == 0 {
                    if let Some(mut span) = candidate.first_span {
                        if candidate.candidate_size != 0 {
                            span.size = span.size.min(candidate.candidate_size);
                        }
                        let previous = runtime.previous_span_epoch(&[span])?;
                        let recorded = self
                            .pools
                            .get(&span.serial)
                            .map(|pool| pool.shadow.pending_epoch(&[span]))
                            .transpose()?;
                        owners.push(format!("storage_slot0 span={span:#x?} previous_writer={previous:?} recorded_writer={recorded:?}"));
                    }
                }
            }
        }
        let source_description = format!("{sources:#x?}");
        let mut inputs = Vec::new();
        for (label, source) in sources {
            let id = self.id()?;
            self.gpu
                .create_buffer(id, source.size)
                .map_err(Error::Renderer)?;
            transients.push(id);
            self.gpu
                .copy_buffer(source.buffer, source.offset, id, 0, source.size)
                .map_err(Error::Renderer)?;
            inputs.push(Input {
                label,
                snapshot: vk::BufferReadback {
                    buffer: id,
                    offset: 0,
                    size: source.size,
                },
            });
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let operation = NEXT.fetch_add(1, Ordering::Relaxed);
        let metadata = format!(
            "input={:?} key={:?} variant={:02x?} pipeline={pipeline} program={program} operation={operation} replay_epoch={epoch:?} pre_dispatch_recorded={:?} groups={groups:?} local={:?} indirect={indirect:?}\nimmutable_context={:#x?}\nowners={owners:?}\nsource_bindings={source_description}\nUBO3 offsets use bytes: C3[148..149] is 0x940..0x960, not 0x250. Imported coherent storage can still have concurrent guest writes after the pre-dispatch copy; this snapshot alone does not prove race absence.",
            shader.input_id,
            shader.cache_key,
            shader.source_variant,
            self.gpu.recorded(),
            shader.local_size,
            check.context
        );
        check.capture = Some(Arc::new(Inputs {
            directory: config.directory.clone(),
            operation,
            metadata,
            inputs,
        }));
        static REPORTED: OnceLock<()> = OnceLock::new();
        REPORTED.get_or_init(|| eprintln!("nvn: selected storage fault input capture input={} bytes_per_dispatch={total}; EVERY matching dispatch retains its own pre-body GPU copies through its verdict, only faults save files; existing recording byte budget applies, NOT timing acceptance", config.input));
        Ok(())
    }
}
