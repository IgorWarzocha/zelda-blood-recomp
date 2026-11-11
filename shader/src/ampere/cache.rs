//! Native lowering precedes the SPIR-V service cache. Reused material programs
//! must not repeat Eglantine's instruction analysis on every program creation.
use super::{Error, Program, identity, native_kind};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

const MAX_BYTES: usize = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 16384;

struct Entry {
    identity: u64,
    control: Vec<u8>,
    code: Vec<u8>,
    task: Option<(Vec<u8>, u64)>,
    program: Program,
    bytes: usize,
}

#[derive(Default)]
pub struct Cache {
    entries: VecDeque<Entry>,
    bytes: usize,
    requests: u64,
    hits: u64,
    directory: Option<PathBuf>,
    source_root: Option<PathBuf>,
    original_sources: HashSet<[u8; 32]>,
    persistence_failed: bool,
}

impl Cache {
    /// Static archive preparation and live program creation share this cache.
    /// Its namespace fingerprints the actual native compiler sources.
    pub fn set_directory(&mut self, root: &Path) {
        if self.source_root.as_deref() != Some(root) {
            self.original_sources.clear();
            self.entries.clear();
            self.bytes = 0;
        }
        self.directory = Some(super::disk::directory(root));
        self.source_root = Some(root.to_owned());
    }

    pub fn persistence_failed(&self) -> bool {
        self.persistence_failed
    }

    pub fn lower(
        &mut self,
        control: &[u8],
        code: &[u8],
        task: Option<(&[u8], u64)>,
    ) -> Result<Program, Error> {
        if !super::is_native(control) {
            return Err(Error::Control);
        }
        let control_len = match super::word(control, 0x30) {
            0 => 0xd8,
            n => n as usize,
        };
        let code_len =
            (super::word(control, 0x38) as usize).max(super::word(control, 0x44) as usize);
        if control_len > control.len() || code_len > code.len() {
            return Err(Error::Code);
        }
        let control = &control[..control_len];
        let code = &code[..code_len];
        self.requests = self.requests.saturating_add(1);
        let identity = identity(control, code)?;
        let kind = native_kind(control);
        let task = if kind.is_some() { task } else { None };
        let source_key = super::disk::key(control, code, task);
        if let Some(root) = &self.source_root {
            if self.original_sources.insert(source_key) {
                if let Err(err) =
                    super::provenance::remember_original(root, &source_key, control, code, task)
                {
                    self.persistence_failed = true;
                    self.original_sources.remove(&source_key);
                    eprintln!("shader: original native source persistence failed: {err}");
                    return Err(Error::Persistence(err));
                }
            }
        }
        // The hash is an index hint only: compare all source bytes and paired
        // task metadata so a collision cannot select another shader's output.
        if let Some(index) = self.entries.iter().position(|entry| {
            entry.identity == identity
                && entry.control == control
                && entry.code == code
                && entry
                    .task
                    .as_ref()
                    .map(|(bytes, id)| (bytes.as_slice(), *id))
                    == task
        }) {
            let entry = self.entries.remove(index).unwrap();
            let output = entry.program.clone();
            self.entries.push_back(entry);
            self.hits = self.hits.saturating_add(1);
            if self.hits == 1 || self.hits % 128 == 0 {
                eprintln!(
                    "shader: native cache hit id={identity:016x} hits={} requests={}",
                    self.hits, self.requests
                );
            }
            return Ok(output);
        }
        let disk_key = self
            .directory
            .as_ref()
            .map(|_| super::disk::key(control, code, task));
        let prepared = self
            .directory
            .as_ref()
            .zip(disk_key.as_ref())
            .and_then(|(dir, key)| super::disk::read(dir, key));
        let was_prepared = prepared.is_some();
        let declared = super::word(control, 0x38) as usize;
        let header = if code.len() >= 4 {
            let word = super::word(code, 0);
            if matches!(word & 31, 1 | 2) && (word >> 5) & 31 == 4 {
                128
            } else {
                0
            }
        } else {
            0
        };
        if !was_prepared {
            eprintln!(
                "shader: native lowering start id={identity:016x} kind={kind:?} control={:#x} code={:#x} instruction_bound={} requests={} hits={}",
                control.len(),
                declared,
                declared.saturating_sub(header) / 16,
                self.requests,
                self.hits
            );
        }
        let started = Instant::now();
        let result = if let Some(program) = prepared {
            self.hits += 1;
            Ok(program)
        } else if kind.is_some() {
            super::lower_mesh(control, code, task)
        } else {
            super::lower(control, code)
        };
        let program = match result {
            Ok(program) => program,
            Err(error) => {
                eprintln!(
                    "shader: native lowering failed id={identity:016x} elapsed_ms={} error={error:?}",
                    started.elapsed().as_millis()
                );
                return Err(error);
            }
        };
        if let Some(root) = &self.source_root {
            if let Err(err) = super::provenance::associate(root, &source_key, &program) {
                self.persistence_failed = true;
                eprintln!("shader: native output provenance persistence failed: {err}");
                return Err(Error::Persistence(err));
            }
        }
        if !was_prepared {
            eprintln!(
                "shader: native lowering done id={identity:016x} elapsed_ms={} portable_bytes={:#x}",
                started.elapsed().as_millis(),
                program.code.len()
            );
        }
        if !was_prepared {
            if let Some((dir, key)) = self.directory.as_ref().zip(disk_key.as_ref()) {
                if !super::disk::write(dir, key, &program) {
                    self.persistence_failed = true;
                    eprintln!(
                        "shader: native source preparation could not persist {}",
                        dir.display()
                    );
                }
            }
        }
        let bytes = [
            control.len(),
            code.len(),
            task.map_or(0, |(bytes, _)| bytes.len()),
            program.control.len(),
            program.code.len(),
        ]
        .into_iter()
        .fold(0usize, usize::saturating_add);
        // Eviction only discards a compilation cache; immutable published
        // programs retain their own data and can be replayed after eviction.
        if bytes <= MAX_BYTES {
            while self.entries.len() >= MAX_ENTRIES || self.bytes.saturating_add(bytes) > MAX_BYTES
            {
                let Some(old) = self.entries.pop_front() else {
                    break;
                };
                self.bytes -= old.bytes;
            }
            self.entries.push_back(Entry {
                identity,
                control: control.to_vec(),
                code: code.to_vec(),
                task: task.map(|(bytes, id)| (bytes.to_vec(), id)),
                program: program.clone(),
                bytes,
            });
            self.bytes += bytes;
        }
        Ok(program)
    }
}
