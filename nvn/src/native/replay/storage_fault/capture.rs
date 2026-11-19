//! Selected real compute inputs, copied immediately before their own dispatch.
//! ZELDA_GPU_STORAGE_FAULT_CAPTURE=<native source identity>@<private directory> captures
//! SSBO slot 0, prepared UBO slot 3 and any indirect launch arguments. Every
//! matching dispatch gets its own immutable ticket; only a fault saves files.
use super::{Check, Error, Executor};
use crate::native::DeviceSession;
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

impl Config {
    fn matches(&self, identity: [u8; 32]) -> bool {
        self.input == format!("{:?}", shader::CacheKey::from(identity))
    }
}

fn config() -> Result<Option<&'static Config>, Error> {
    static CONFIG: OnceLock<Result<Option<Config>, String>> = OnceLock::new();
    CONFIG.get_or_init(|| {
        let Some(value) = std::env::var_os("ZELDA_GPU_STORAGE_FAULT_CAPTURE") else {
            return Ok(None);
        };
        let value = value.into_string().map_err(|_| "storage fault capture must be UTF-8")?;
        let (input, path) = value.split_once('@').ok_or("storage fault capture requires native-source@directory")?;
        if input.len() != 64 || !input.bytes().all(|b| b.is_ascii_hexdigit()) || path.is_empty() {
            return Err("storage fault capture requires one exact 64-digit native source and nonempty directory".into());
        }
        Ok(Some(Config { input: input.to_ascii_lowercase(), directory: PathBuf::from(path) }))
    }).as_ref().map(|value| value.as_ref()).map_err(|error| Error::Unsupported(error.clone()))
}

pub(super) fn selected(identity: [u8; 32]) -> Result<bool, Error> {
    Ok(config()?.is_some_and(|config| config.matches(identity)))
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

impl Executor {
    pub(in crate::native::replay) fn snapshot_storage_fault_inputs(
        &mut self,
        runtime: &DeviceSession,
        identity: [u8; 32],
        uses: &[vk::NativeBufferUse],
        check: &mut Check,
        transients: &mut Vec<u64>,
        pipeline: u64,
        program: u64,
        groups: [u32; 3],
        indirect: Option<vk::graphics::IndirectBuffer>,
    ) -> Result<(), Error> {
        let Some(config) = config()? else {
            return Ok(());
        };
        if !config.matches(identity) {
            return Ok(());
        }
        if !runtime.phase.recording() {
            return Err(Error::Unsupported("storage fault input capture requires queued replay; no diagnostic synchronous fallback".into()));
        }
        let context = check.native_context.as_ref().ok_or(Error::Argument)?;
        let mut sources = Vec::new();
        for (label, physical, size) in context.capture_ranges()? {
            let mut binding = None;
            for source in uses {
                let address = self
                    .gpu
                    .buffer_device_address(source.buffer, source.offset, source.size)
                    .map_err(Error::Renderer)?;
                if let Some(delta) = physical.checked_sub(address) {
                    if delta
                        .checked_add(size)
                        .is_some_and(|end| end <= source.size)
                    {
                        binding = Some(vk::BufferReadback {
                            buffer: source.buffer,
                            offset: source.offset + delta,
                            size,
                        });
                        break;
                    }
                }
            }
            sources.push((
                label,
                binding.ok_or_else(|| {
                    Error::Unsupported(format!(
                        "selected native fault input {label} has no retained physical binding"
                    ))
                })?,
            ));
        }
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
            "native_source={identity:02x?} pipeline={pipeline} program={program} operation={operation} replay_epoch={epoch:?} pre_dispatch_recorded={:?} groups={groups:?} indirect={indirect:?}\nimmutable_native_context={:#x?}\nsource_bindings={source_description}\nExact prepared native resource copies before this dispatch; declared bindings are not proof of executed loads.",
            self.gpu.recorded(),
            check.native_context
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
