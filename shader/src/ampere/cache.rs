//! Native lowering precedes the SPIR-V service cache. Reused material programs
//! must not repeat Eglantine's instruction analysis on every program creation.
use super::{Error, Program, identity, native_kind};
use std::collections::VecDeque;
use std::time::Instant;

const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 256;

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
}

impl Cache {
    pub fn lower(
        &mut self,
        control: &[u8],
        code: &[u8],
        task: Option<(&[u8], u64)>,
    ) -> Result<Program, Error> {
        if !super::is_native(control) {
            return Err(Error::Control);
        }
        self.requests = self.requests.saturating_add(1);
        let identity = identity(control, code)?;
        let kind = native_kind(control);
        let task = if kind.is_some() { task } else { None };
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
        eprintln!(
            "shader: native lowering start id={identity:016x} kind={kind:?} control={:#x} code={:#x} instruction_bound={} requests={} hits={}",
            control.len(),
            declared,
            declared.saturating_sub(header) / 16,
            self.requests,
            self.hits
        );
        let started = Instant::now();
        let result = if kind.is_some() {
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
        eprintln!(
            "shader: native lowering done id={identity:016x} elapsed_ms={} portable_bytes={:#x}",
            started.elapsed().as_millis(),
            program.code.len()
        );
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
