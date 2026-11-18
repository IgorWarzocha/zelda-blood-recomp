//! Opt-in real GPU source and operation evidence, never desktop pixels.
pub(in crate::native) mod compute;
pub(in crate::native) mod input;
mod operation;
pub(in crate::native) mod physical;
mod producer;
mod target;
mod white;
use super::Error;
pub(super) use producer::CaptureProducer;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::Instant;
pub(in crate::native) use target::SelectedTarget;

const CAPTURE_ALIAS_POLICY: &str = "capture_execution_policy=persistent_exact_owner_image_sharing_disabled_while_frame_dump_configured_from_startup normal_alias_and_performance_reproduction_not_established\n";

pub(super) struct FrameDump {
    at: u64,
    path: PathBuf,
    written: u64,
    operation_progress: std::sync::Mutex<operation::Progress>,
    count: u64,
    min_instances: Option<u32>,
    trigger: Option<PathBuf>,
    stage: Stage,
    pub(super) source_ordinal: u64,
    started: Instant,
    after_ms: u64,
    pub(in crate::native) inputs: bool,
    producer: Option<[u8; 32]>,
    target: Option<target::Target>,
    compute_operands: Option<compute::OperandSelection>,
    pub(super) white_match: Option<white::Search>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Stage {
    Presented,
    Source,
    Operation,
    ComputeOutput,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Self::Presented => "presented",
            Self::Source => "source",
            Self::Operation => "operation",
            Self::ComputeOutput => "compute-output",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Source {
    pub image: u64,
    pub serial: u64,
    pub native_format: u32,
    pub crop: [i32; 4],
    pub host_extent: [u32; 2],
}

impl FrameDump {
    pub(in crate::native) fn pending(&self) -> bool {
        if matches!(self.stage, Stage::Operation | Stage::ComputeOutput) {
            return self
                .operation_progress
                .lock()
                .expect("operation capture progress poisoned")
                .sources
                .len()
                < self.count as usize;
        }
        self.written < self.count
            && self
                .white_match
                .as_ref()
                .is_none_or(|search| search.pending())
    }

    pub(in crate::native) fn capture_producer_inputs_pending(&self) -> bool {
        self.inputs
            && self.producer.is_some()
            && self.pending()
            && self.source_ordinal >= self.at.saturating_sub(1)
            && self.started.elapsed().as_millis() >= u128::from(self.after_ms)
            && self.trigger.as_ref().is_none_or(|path| path.is_file())
    }

    pub(in crate::native) fn capture_producer_source(&self, source: [u8; 32]) -> bool {
        self.capture_producer_inputs_pending() && self.producer == Some(source)
    }

    pub(in crate::native) fn operation_pending(&self) -> bool {
        self.stage == Stage::Operation && self.capture_producer_inputs_pending()
    }

    pub(super) fn requires_producer(&self) -> bool {
        self.producer.is_some()
    }

    pub(super) fn from_env() -> Result<Option<Self>, Error> {
        let at = std::env::var_os("ZELDA_FRAME_DUMP_AT");
        let path = std::env::var_os("ZELDA_FRAME_DUMP_PATH");
        let stage = std::env::var_os("ZELDA_FRAME_DUMP_STAGE");
        let after = std::env::var_os("ZELDA_FRAME_DUMP_AFTER_MS");
        let count = std::env::var_os("ZELDA_FRAME_DUMP_COUNT");
        let trigger = std::env::var_os("ZELDA_FRAME_DUMP_TRIGGER");
        let inputs = std::env::var_os("ZELDA_FRAME_DUMP_INPUTS");
        let producer = std::env::var_os("ZELDA_FRAME_DUMP_PRODUCER");
        let matching = std::env::var_os("ZELDA_FRAME_DUMP_MATCH");
        let target = std::env::var_os("ZELDA_FRAME_DUMP_TARGET");
        let compute_operands = std::env::var_os("ZELDA_FRAME_DUMP_COMPUTE_OPERANDS");
        let min_instances = std::env::var_os("ZELDA_FRAME_DUMP_MIN_INSTANCES");
        let Some(at) = at else {
            if path.is_some()
                || stage.is_some()
                || after.is_some()
                || count.is_some()
                || trigger.is_some()
                || inputs.is_some()
                || producer.is_some()
                || matching.is_some()
                || target.is_some()
                || compute_operands.is_some()
                || min_instances.is_some()
            {
                return Err(Error::FrameDump(
                    "ZELDA_FRAME_DUMP options require ZELDA_FRAME_DUMP_AT".into(),
                ));
            }
            return Ok(None);
        };
        let inputs = match inputs.as_deref().and_then(|value| value.to_str()) {
            None if inputs.is_none() => false,
            Some("0") => false,
            Some("1") => true,
            _ => {
                return Err(Error::FrameDump(
                    "ZELDA_FRAME_DUMP_INPUTS must be 0 or 1".into(),
                ));
            }
        };
        let count = match count {
            None => 1,
            Some(value) => value
                .to_str()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|&n| (1..=2).contains(&n))
                .ok_or_else(|| Error::FrameDump("ZELDA_FRAME_DUMP_COUNT must be 1 or 2".into()))?,
        };
        let trigger = trigger.map(PathBuf::from);
        if trigger
            .as_ref()
            .is_some_and(|p| p.try_exists().unwrap_or(true))
        {
            return Err(Error::FrameDump(
                "ZELDA_FRAME_DUMP_TRIGGER must not exist at startup".into(),
            ));
        }
        let at = at
            .to_str()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n != 0)
            .ok_or_else(|| {
                Error::FrameDump("ZELDA_FRAME_DUMP_AT must be a positive capture ordinal".into())
            })?;
        let after_ms = match after {
            None => 0,
            Some(value) => value
                .to_str()
                .and_then(|value| value.parse::<u64>().ok())
                .ok_or_else(|| {
                    Error::FrameDump(
                        "ZELDA_FRAME_DUMP_AFTER_MS must be unsigned milliseconds".into(),
                    )
                })?,
        };
        let stage = match stage.as_deref() {
            None => Stage::Presented,
            Some(stage) => match stage.to_str() {
                Some("presented") => Stage::Presented,
                Some("source") => Stage::Source,
                Some("operation") => Stage::Operation,
                Some("compute-output") => Stage::ComputeOutput,
                _ => {
                    return Err(Error::FrameDump(
                        "ZELDA_FRAME_DUMP_STAGE must be presented, source, operation or compute-output".into(),
                    ));
                }
            },
        };
        let producer = producer.map(|value| {
            let text = value.to_str().ok_or_else(|| Error::FrameDump("producer source must be UTF-8".into()))?;
            if !inputs || stage == Stage::Presented || text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::FrameDump("ZELDA_FRAME_DUMP_PRODUCER needs one exact 64-digit source and INPUTS=1 outside STAGE=presented".into()));
            }
            let mut identity = [0;32];
            for (index, byte) in identity.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&text[index*2..index*2+2], 16).map_err(|_| Error::Argument)?;
            }
            Ok(identity)
        }).transpose()?;
        let min_instances = min_instances.map(|value| {
            if stage != Stage::Operation {
                return Err(Error::FrameDump("ZELDA_FRAME_DUMP_MIN_INSTANCES requires STAGE=operation".into()));
            }
            value.to_str().and_then(|v| v.parse::<u32>().ok())
                .filter(|n| (1..=64).contains(n))
                .ok_or_else(|| Error::FrameDump("ZELDA_FRAME_DUMP_MIN_INSTANCES must be 1..=64; GPU-indirect launch counts are not selected".into()))
        }).transpose()?;
        let target = target::Target::from_env(producer.is_some(), stage)?;
        if stage == Stage::ComputeOutput
            && (producer.is_none() || target.is_none() || at != 1 || count != 1)
        {
            return Err(Error::FrameDump(
                "compute-output requires AT=1, COUNT=1, PRODUCER, INPUTS=1 and TARGET".into(),
            ));
        }
        let compute_operands = compute_operands
            .map(|value| compute::OperandSelection::parse(value, stage))
            .transpose()?;
        if matches!(&target, Some(target::Target::FirstOperation)) && count != 1 {
            return Err(Error::FrameDump(
                "TARGET=first-operation requires COUNT=1".into(),
            ));
        }
        if stage == Stage::Operation && (producer.is_none() || target.is_none() || at != 1) {
            return Err(Error::FrameDump(
                "operation capture requires AT=1, PRODUCER, INPUTS=1 and TARGET".into(),
            ));
        }
        let path = path
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("build/diagnostics/guest-frame.rgba"));
        if path.file_name().is_none() {
            return Err(Error::FrameDump(
                "ZELDA_FRAME_DUMP_PATH must name an output file".into(),
            ));
        }
        let white_match = match matching.as_deref() {
            None => None,
            Some(value)
                if value == "white"
                    && stage == Stage::Source
                    && count == 1
                    && producer.is_none() =>
            {
                Some(white::Search::open(&path)?)
            }
            Some(_) => return Err(Error::FrameDump(
                "ZELDA_FRAME_DUMP_MATCH supports white with STAGE=source, COUNT=1 and no PRODUCER"
                    .into(),
            )),
        };
        eprintln!(
            "nvn: actual GPU frame dump enabled at {} ordinal {at}, after {after_ms} ms, count={count}, min_instances={min_instances:?}, trigger={trigger:?}, physical_producer={producer:?}, target={target:?}, output {}",
            stage.name(),
            path.display()
        );
        Ok(Some(Self {
            at,
            path,
            written: 0,
            operation_progress: std::sync::Mutex::new(operation::Progress::default()),
            count,
            min_instances,
            trigger,
            stage,
            source_ordinal: 0,
            started: Instant::now(),
            after_ms,
            inputs,
            producer,
            target,
            compute_operands,
            white_match,
        }))
    }

    /// Called once per resolved GPU source, including unavailable host display.
    /// Source selection never asserts that the host accepted a presentation.
    pub(super) fn observe_source(
        &mut self,
        physical_ordinal: u64,
        host_displayed: bool,
    ) -> Result<bool, Error> {
        if matches!(self.stage, Stage::Operation | Stage::ComputeOutput) || !self.pending() {
            return Ok(false);
        }
        self.source_ordinal = self
            .source_ordinal
            .checked_add(1)
            .ok_or_else(|| Error::FrameDump("GPU source capture ordinal overflow".into()))?;
        // A time floor avoids guessing frame counts while guest loading and
        // replay speed vary. It selects one real source, never another image.
        if self.after_ms != 0 && self.started.elapsed().as_millis() < u128::from(self.after_ms) {
            return Ok(false);
        }
        if self.written == 0 && self.trigger.as_ref().is_some_and(|p| !p.is_file()) {
            return Ok(false);
        }
        Ok(match self.stage {
            Stage::Presented => host_displayed && physical_ordinal >= self.at,
            Stage::Source => self.source_ordinal >= self.at,
            Stage::Operation | Stage::ComputeOutput => false,
        })
    }

    pub(super) fn write(
        &mut self,
        ordinal: u64,
        host_displayed: bool,
        window: u64,
        source: Source,
        image: &vk::graphics::RgbaImage,
        producer: &producer::CaptureProducer,
    ) -> Result<(), Error> {
        if self.source_ordinal == 0 || (self.stage == Stage::Presented && !host_displayed) {
            return Err(Error::FrameDump(
                "capture does not satisfy its GPU source/display stage".into(),
            ));
        }
        let path = if self.written == 0 {
            self.path.clone()
        } else {
            let mut path = self.path.as_os_str().to_os_string();
            path.push(format!(".{}", self.written + 1));
            PathBuf::from(path)
        };
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(".json");
        let sidecar = PathBuf::from(sidecar);
        let [x, y, width, height] = source.crop;
        let [host_width, host_height] = source.host_extent;
        // UNORM describes storage, not whether guest shaders have already
        // encoded display RGB. Do not instruct readers to gamma-encode twice.
        let storage_transfer = if image.srgb { "sRGB" } else { "UNORM" };
        let metadata = format!(
            r#"{{
  "schema_version": 3,
  "present_ordinal": {ordinal},
  "source_ordinal": {source_ordinal},
  "selection_basis": "{stage}",
  "selection_after_ms": {after_ms},
  "selection_match": "{matching}",
  "capture_index": {capture_index},
  "capture_count": {capture_count},
  "capture_elapsed_ms": {elapsed_ms},
  "window": "{window:#x}",
  "texture_serial": {serial},
  "gpu_image_id": {gpu},
  "source_native_format": {native},
  "source_vk_format": {format},
  "source_vk_format_name": "{format_name:?}",
  "width": {image_width},
  "height": {image_height},
  "row_stride": {stride},
  "byte_len": {len},
  "channel_order": "RGBA",
  "component_type": "UNORM8",
  "storage_layout": "linear_rows",
  "storage_format_transfer": "{storage_transfer}",
  "transfer": "unspecified_guest_content",
  "mip_level": 0,
  "layer": 0,
  "crop": {{"x": {x}, "y": {y}, "width": {width}, "height": {height}}},
  "host_extent": {{"width": {host_width}, "height": {host_height}}},
  "gpu_source_ready": true,
  "host_displayed": {host_displayed},
  "display_observation": "queue_present_acceptance_only_not_scanout",
  "captured_after_successful_present": {host_displayed},
  "overlay_included": false
}}
"#,
            serial = source.serial,
            gpu = source.image,
            native = source.native_format,
            format = image.source_format.as_raw(),
            format_name = image.source_format,
            image_width = image.width,
            image_height = image.height,
            stride = u64::from(image.width) * 4,
            len = image.bytes.len(),
            source_ordinal = self.source_ordinal,
            after_ms = self.after_ms,
            capture_index = self.written + 1,
            capture_count = self.count,
            elapsed_ms = self.started.elapsed().as_millis(),
            stage = self.stage.name(),
            matching = if self.white_match.is_some() {
                "white"
            } else if self.producer.is_some() {
                "producer_output_generation"
            } else {
                "none"
            }
        );
        let result = (|| -> std::io::Result<()> {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            producer.write(&path)?;
            // Reserve metadata first. A collision cannot pair a new raw image
            // with old valid metadata, and partial output is never a valid capture.
            let mut json = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&sidecar)?;
            let mut raw = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            raw.write_all(&image.bytes)?;
            raw.sync_all()?;
            json.write_all(metadata.as_bytes())?;
            json.sync_all()?;
            Ok(())
        })();
        result.map_err(|error| {
            Error::FrameDump(format!(
                "write {} and {}: {error}",
                path.display(),
                sidecar.display()
            ))
        })?;
        self.written += 1;
        if let Some(search) = &mut self.white_match {
            search.saved(self.source_ordinal)?;
        }
        eprintln!(
            "nvn: actual GPU frame dump complete: source_ordinal={}, present={ordinal}, host_displayed={host_displayed}, texture_serial={}, gpu_image={}, {}x{}, source_format={:?}, bytes={}, output={}, metadata={}",
            self.source_ordinal,
            source.serial,
            source.image,
            image.width,
            image.height,
            image.source_format,
            image.bytes.len(),
            path.display(),
            sidecar.display()
        );
        Ok(())
    }
}
