//! Explicit server preparation session; no local code generation on a miss.
use super::*;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::PathBuf,
    time::Duration,
};

mod arrivals;
mod consume;
mod progress;

type Header = BTreeMap<String, String>;

pub(in crate::native::replay) struct Session {
    directory: PathBuf,
    inventory: Option<Header>,
    stream: Option<File>,
    pending: Vec<u8>,
    optimize: bool,
    server_share: u8,
    completed: bool,
}

impl Session {
    pub(in crate::native::replay) fn request(
        root: &Path,
        caps: vk::NativeCapabilities,
        fault_source: Option<[u8; 32]>,
        prepare_archives: bool,
    ) -> Result<Option<Self>, Error> {
        let Some(directory) = std::env::var_os("ZELDA_NATIVE_PREP_STREAM") else {
            return Ok(None);
        };
        let directory = PathBuf::from(directory);
        if !directory.is_absolute() || !directory.is_dir() || !prepare_archives {
            return Err(failure(
                "remote session requires an absolute existing directory and native archive startup",
            ));
        }
        for name in [
            "request.tsv",
            "inventory-ready",
            "ready.tsv",
            "done.tsv",
            "failed.txt",
            "cancelled",
            "ack",
        ] {
            if directory.join(name).exists() {
                return Err(failure(format!("stale remote session entry {name}")));
            }
        }
        fs::create_dir_all(root).map_err(io_error)?;
        let root = root.canonicalize().map_err(io_error)?;
        let root = root
            .to_str()
            .filter(|path| !path.contains(['\n', '\r', '\t']))
            .ok_or_else(|| failure("source root must be a UTF-8 TSV path"))?;
        let target = CpuPreparationTarget::from(caps);
        let optimize = n::optimization_enabled().map_err(failure)?;
        let server_share = std::env::var("ZELDA_NATIVE_PREP_SERVER_SHARE").map_or_else(
            |error| match error {
                std::env::VarError::NotPresent => Ok(60),
                _ => Err(failure("server share must be UTF-8")),
            },
            |value| {
                value
                    .parse::<u8>()
                    .map_err(|_| failure("invalid server share"))
            },
        )?;
        if server_share > 100 {
            return Err(failure("server share must be in 0..=100"));
        }
        let fault = fault_source.map_or_else(|| "-".into(), |value| hex(&value));
        let session = Self {
            directory,
            inventory: None,
            stream: None,
            pending: Vec::new(),
            optimize,
            server_share,
            completed: false,
        };
        session.atomic("request.tsv", format!(
            "version\t1\ncompiler\t{}\nsource_root\t{root}\ncompute_subgroup_size\t{}\ndynamic_offsets\t{}\ncooperative_matrix\t{}\nfault_source\t{fault}\noptimize\t{}\nserver_share\t{server_share}\n",
            n::compiler_identity(), target.compute_subgroup_size,
            u8::from(target.dynamic_texture_offsets), u8::from(target.cooperative_matrix),
            u8::from(optimize),
        ).as_bytes())?;
        eprintln!(
            "nvn: shared CPU preparation requested session={} target={target:?} optimize={optimize} server_share={server_share}; disjoint local/server work, no remote-miss fallback",
            session.directory.display()
        );
        Ok(Some(session))
    }

    pub(in crate::native::replay) fn wait_inventory(
        &mut self,
        mut pump: impl FnMut() -> Result<(), Error>,
    ) -> Result<(), Error> {
        loop {
            self.check_failure()?;
            if let Some(header) = self.header("inventory-ready")? {
                check_identity(&header, self.optimize, self.server_share)?;
                number(&header, "sources")?;
                number(&header, "recipes")?;
                self.inventory = Some(header);
                return Ok(());
            }
            pump()?;
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn atomic(&self, name: &str, bytes: &[u8]) -> Result<(), Error> {
        let temporary = self
            .directory
            .join(format!(".{name}.{}.tmp", std::process::id()));
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temporary)
            .map_err(io_error)?;
        file.write_all(bytes).map_err(io_error)?;
        file.sync_all().map_err(io_error)?;
        fs::rename(&temporary, self.directory.join(name)).map_err(io_error)?;
        File::open(&self.directory)
            .and_then(|file| file.sync_all())
            .map_err(io_error)
    }

    fn check_failure(&self) -> Result<(), Error> {
        if let Some(detail) = read_optional(&self.directory.join("failed.txt"), 65536)? {
            return Err(failure(format!("server/transport failed: {detail}")));
        }
        if self.directory.join("cancelled").exists() {
            return Err(failure("server session cancelled"));
        }
        Ok(())
    }

    fn header(&self, name: &str) -> Result<Option<Header>, Error> {
        let Some(bytes) = read_optional(&self.directory.join(name), 65536)? else {
            return Ok(None);
        };
        let mut header = Header::new();
        for line in bytes.lines() {
            let (key, value) = line
                .split_once('\t')
                .ok_or_else(|| failure("invalid header TSV"))?;
            if value.contains('\t') || header.insert(key.into(), value.into()).is_some() {
                return Err(failure("duplicate or invalid header key"));
            }
        }
        Ok(Some(header))
    }

    fn next_line(&mut self) -> Result<Option<String>, Error> {
        if self.stream.is_none() {
            match File::open(self.directory.join("ready.tsv")) {
                Ok(file) => self.stream = Some(file),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(io_error(error)),
            }
        }
        loop {
            if let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
                let mut line: Vec<_> = self.pending.drain(..=end).collect();
                line.pop();
                return String::from_utf8(line)
                    .map(Some)
                    .map_err(|_| failure("invalid event UTF-8"));
            }
            if self.pending.len() > 131072 {
                return Err(failure("remote event exceeds ingestion limit"));
            }
            let mut chunk = [0; 8192];
            let count = self
                .stream
                .as_mut()
                .unwrap()
                .read(&mut chunk)
                .map_err(io_error)?;
            if count == 0 {
                return Ok(None);
            }
            self.pending.extend_from_slice(&chunk[..count]);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.completed {
            if let Err(error) = self.atomic(
                "cancelled",
                b"desktop preparation ended before completion\n",
            ) {
                eprintln!("nvn: remote cancellation publication failed: {error:?}");
            }
        }
    }
}

fn read_optional(path: &Path, limit: usize) -> Result<Option<String>, Error> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(error)),
    };
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() > limit {
        return Err(failure("remote metadata exceeds ingestion limit"));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| failure("remote metadata is not UTF-8"))
}

fn field<'a>(header: &'a Header, key: &str) -> Result<&'a str, Error> {
    header
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| failure(format!("missing {key}")))
}

fn number(header: &Header, key: &str) -> Result<usize, Error> {
    field(header, key)?
        .parse::<usize>()
        .map_err(|_| failure(format!("invalid {key}")))
}

fn check_identity(header: &Header, optimize: bool, server_share: u8) -> Result<(), Error> {
    if field(header, "version")? != "1" || field(header, "compiler")? != n::compiler_identity() {
        return Err(failure("server compiler/protocol mismatch"));
    }
    if field(header, "optimize")? != if optimize { "1" } else { "0" } {
        return Err(failure("server optimizer policy mismatch"));
    }
    if number(header, "server_share")? != usize::from(server_share) {
        return Err(failure("server work partition mismatch"));
    }
    Ok(())
}

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn failure(detail: impl std::fmt::Display) -> Error {
    Error::Unsupported(format!("native remote preparation: {detail}"))
}

fn io_error(error: std::io::Error) -> Error {
    failure(error)
}
