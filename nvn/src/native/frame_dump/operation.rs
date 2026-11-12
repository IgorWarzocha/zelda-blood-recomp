//! Operation evidence has no present ordinal and never consumes a frame capture.
use super::*;

#[derive(Default)]
pub(super) struct Progress {
    pub sources: Vec<Vec<[u8; 32]>>,
}

impl FrameDump {
    pub(in crate::native) fn operation_accepts_launch(
        &self,
        instances: u32,
        indirect: bool,
    ) -> bool {
        self.min_instances
            .is_none_or(|min| !indirect && instances >= min)
    }

    pub(in crate::native) fn operation_target_matches(
        &self,
        area: vk::graphics::api::Rect2D,
        formats: &[vk::graphics::api::Format],
    ) -> bool {
        self.operation_pending()
            && self
                .target
                .as_ref()
                .is_some_and(|target| target.matches(area, formats))
    }

    pub(in crate::native) fn operation_accepts_sources(
        &self,
        sources: &[[u8; 32]],
    ) -> Result<bool, Error> {
        if !self.operation_pending() {
            return Ok(false);
        }
        let progress = self
            .operation_progress
            .lock()
            .map_err(|_| Error::FrameDump("operation capture progress poisoned".into()))?;
        Ok(!progress.sources.iter().any(|old| old == sources))
    }

    pub(in crate::native) fn write_operation(
        &self,
        producer: &CaptureProducer,
        sources: Vec<[u8; 32]>,
    ) -> Result<(), Error> {
        if !self.operation_pending() {
            return Err(Error::FrameDump("operation capture is not armed".into()));
        }
        let mut progress = self
            .operation_progress
            .lock()
            .map_err(|_| Error::FrameDump("operation capture progress poisoned".into()))?;
        let written = progress.sources.len() as u64;
        let mut path = self.path.as_os_str().to_os_string();
        if written != 0 {
            path.push(format!(".{}", written + 1));
        }
        let path = PathBuf::from(path);
        let result = (|| -> std::io::Result<()> {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            producer.write(&path)?;
            let mut manifest = path.as_os_str().to_os_string();
            manifest.push(".operation.json");
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(PathBuf::from(manifest))?;
            writeln!(
                file,
                "{{\"schema_version\":1,\"selection_basis\":\"actual_operation\",\"min_direct_instances\":{},\"capture_index\":{},\"capture_elapsed_ms\":{},\"physical_and_fault_validation\":true,\"present_observation\":false,\"pixel_contribution_proven\":false}}",
                self.min_instances
                    .map_or_else(|| "null".to_owned(), |n| n.to_string()),
                written + 1,
                self.started.elapsed().as_millis()
            )?;
            file.sync_all()
        })();
        result.map_err(|error| {
            Error::FrameDump(format!("operation output {}: {error}", path.display()))
        })?;
        progress.sources.push(sources);
        eprintln!(
            "nvn: actual GPU operation capture complete: index={} output={} no present or pixel-contribution claim; not timing acceptance",
            written + 1,
            path.display()
        );
        Ok(())
    }
}
