//! One opt-in real decoder frame for source-to-GPU pixel comparisons.
use super::fault;
use crate::fault::BootFault;
use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf};

pub(super) struct FrameDump {
    path: PathBuf,
    captured: bool,
}

impl FrameDump {
    pub(super) fn pending(&self) -> bool {
        !self.captured
    }

    pub(super) fn from_env() -> Result<Option<Self>, BootFault> {
        let Some(path) = std::env::var_os("ZELDA_VIDEO_FRAME_DUMP_PATH") else {
            return Ok(None);
        };
        let path = PathBuf::from(path);
        if path.file_name().is_none() {
            return Err(fault(
                "ZELDA_VIDEO_FRAME_DUMP_PATH must name an output file",
            ));
        }
        Ok(Some(Self {
            path,
            captured: false,
        }))
    }

    pub(super) fn capture(
        &mut self,
        decoder: u64,
        slot: &audio::codec::Slot,
        args: &[u64],
    ) -> Result<(), BootFault> {
        if self.captured {
            return Ok(());
        }
        let width = usize::from(slot.width);
        let height = usize::from(slot.height);
        let chroma_stride = 2 * width.div_ceil(2);
        let chroma_rows = height.div_ceil(2);
        let expected = width * height + chroma_stride * chroma_rows;
        if width == 0 || height == 0 || slot.nv12.len() != expected {
            return Err(fault("actual decoder frame dump has invalid NV12 geometry"));
        }
        let mut metadata_path = self.path.clone().into_os_string();
        metadata_path.push(".json");
        let create = |path: &std::path::Path| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
                .map_err(|error| {
                    fault(format!("actual decoder frame create-new {path:?}: {error}"))
                })
        };
        let mut raw = create(&self.path)?;
        let mut metadata = create(std::path::Path::new(&metadata_path))?;
        raw.write_all(&slot.nv12)
            .map_err(|error| fault(format!("actual decoder NV12 frame write: {error}")))?;
        writeln!(metadata,
            "{{\"schema_version\":1,\"format\":\"NV12\",\"source\":\"actual_decoder_owned_full_frame_before_crop\",\"selection\":\"first_nonblank_guest_delivered_picture\",\"decoder\":\"{decoder:#x}\",\"pool\":\"{:#x}\",\"sequence\":{},\"pts_ns\":{},\"width\":{width},\"height\":{height},\"luma_stride\":{width},\"chroma_stride\":{chroma_stride},\"chroma_rows\":{chroma_rows},\"byte_len\":{expected},\"destination_arguments\":{args:?},\"complete\":true}}",
            slot.pool, slot.sequence, slot.pts_ns,
        ).map_err(|error| fault(format!("actual decoder frame metadata write: {error}")))?;
        self.captured = true;
        eprintln!(
            "host: actual decoder NV12 frame captured sequence={} pts_ns={} path={}",
            slot.sequence,
            slot.pts_ns,
            self.path.display()
        );
        Ok(())
    }
}
