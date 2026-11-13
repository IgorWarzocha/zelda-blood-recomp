//! Transport phase facts exist before source inventories and compiler counts.
use super::{Error, RemoteProgress, Screen};

impl Screen {
    pub(in crate::native::replay) fn remote_progress(
        &mut self,
        gpu: &mut vk::GameRenderer,
        progress: RemoteProgress,
    ) -> Result<(), Error> {
        self.model.remote_requested = true;
        self.model.cpu_limit = Some(progress.cpu_limit);
        self.model.server_share = Some(progress.server_share);
        self.model.remote = Some(progress);
        self.draw(gpu)
    }

    pub(in crate::native::replay) fn transport_progress(
        &mut self,
        gpu: &mut vk::GameRenderer,
    ) -> Result<(), Error> {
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
        let phase = match field("phase")? {
            "connecting" => "SERVER CONNECTING",
            "building" => "SERVER BUILDING",
            "mirroring" => "SERVER MIRRORING ASSETS",
            "discovering" => "SERVER SHADER DISCOVERY",
            "preparing" => "COMPILING ASSIGNED SHADERS",
            "complete" => "SERVER COMPLETE",
            "cancelled" => "SERVER CANCELLED",
            "failed" => "SERVER FAILED",
            _ => return Err(failure("unknown progress phase")),
        };
        let cpu_limit = field("cpu_limit")?
            .parse::<u8>()
            .map_err(|_| failure("invalid CPU limit"))?;
        let server_share = field("server_share")?
            .parse::<u8>()
            .map_err(|_| failure("invalid server share"))?;
        if !(1..=100).contains(&cpu_limit) || server_share > 100 {
            return Err(failure("CPU limit or server share out of range"));
        }
        self.remote_progress(
            gpu,
            RemoteProgress {
                phase,
                cpu_limit,
                server_share,
            },
        )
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
