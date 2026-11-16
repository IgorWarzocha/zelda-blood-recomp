//! Transport phase facts exist before source inventories and compiler counts.
use super::{Error, RemoteProgress, Screen};

impl Screen {
    pub(in crate::native::replay) fn remote_progress(
        &mut self,
        gpu: &mut vk::GameRenderer,
        progress: RemoteProgress,
    ) -> Result<(), Error> {
        self.model.startup_active = false;
        self.model.remote_requested = true;
        self.model.cpu_limit = Some(progress.cpu_limit);
        self.model.remote = Some(progress);
        self.draw(gpu)
    }

    pub(in crate::native::replay) fn transport_progress(
        &mut self,
        gpu: &mut vk::GameRenderer,
    ) -> Result<(), Error> {
        self.model.startup_active = false;
        self.model.remote_requested = true;
        let directory = std::env::var_os("ZELDA_NATIVE_PREP_STREAM")
            .ok_or_else(|| failure("remote UI has no session directory"))?;
        let path = std::path::Path::new(&directory).join("progress.tsv");
        let data = match std::fs::read_to_string(path) {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return self.draw(gpu);
            }
            Err(error) => return Err(failure(error)),
        };
        let mut fields = std::collections::BTreeMap::new();
        for line in data.lines() {
            let (key, value) = line
                .split_once('\t')
                .ok_or_else(|| failure("invalid progress field"))?;
            if value.contains('\t') || fields.insert(key, value).is_some() {
                return Err(failure("duplicate or invalid progress field"));
            }
        }
        let field = |key| {
            fields
                .get(key)
                .copied()
                .ok_or_else(|| failure(format!("missing progress {key}")))
        };
        if field("version")? != "1" {
            return Err(failure("unsupported progress version"));
        }
        if field("policy")? != "chunks" || field("chunk_size")? != "5000" {
            return Err(failure("unsupported shared work chunk policy"));
        }
        let phase = match field("phase")? {
            "connecting" => "SERVER CONNECTING",
            "producer-check" => "SERVER CHECKING FROZEN PRODUCER",
            "building" => "SERVER BUILDING",
            "mirroring" => "SERVER MIRRORING ASSETS",
            "known-requests" => "SERVER KNOWN COMPUTE REQUESTS",
            "warm-cache" => "KNOWN COMPUTE ARTIFACTS CACHED",
            "discovering" => "SERVER SHADER DISCOVERY",
            "preparing" => "COMPILING SHARED WORK CHUNKS",
            "complete" => "SERVER COMPLETE",
            "live-mirroring" => "SERVER MIRRORING EXACT INPUTS",
            "live-cold" => "SERVER COMPILING EXACT REQUEST",
            "live-ready" => "SERVER WAITING FOR EXACT REQUESTS",
            "cancelled" => "SERVER CANCELLED",
            "failed" => "SERVER FAILED",
            phase => return Err(failure(format!("unknown progress phase {phase:?}"))),
        };
        let cpu_limit = field("cpu_limit")?
            .parse::<u8>()
            .map_err(|_| failure("invalid CPU limit"))?;
        if !(1..=100).contains(&cpu_limit) {
            return Err(failure("CPU limit out of range"));
        }
        self.remote_progress(gpu, RemoteProgress { phase, cpu_limit })
    }
}

pub(super) fn configured_percent(name: &str, minimum: u8) -> Result<Option<u8>, Error> {
    let value = match std::env::var(name) {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => return Ok(None),
        Err(error) => return Err(failure(error)),
    };
    let value = value
        .parse::<u8>()
        .map_err(|_| failure(format!("invalid {name}")))?;
    if !(minimum..=100).contains(&value) {
        return Err(failure(format!("{name} out of range")));
    }
    Ok(Some(value))
}

fn failure(detail: impl std::fmt::Display) -> Error {
    Error::Unsupported(format!("native preparation progress: {detail}"))
}
