//! One coarse assignment at a time from the session's shared CPU work broker.
use super::*;
use std::{io::BufRead, ops::Range};

pub(super) struct Claims {
    sequence: usize,
    completed: Option<usize>,
    pub(super) assigned: usize,
}

impl Claims {
    pub(super) fn new() -> Self {
        Self {
            sequence: 0,
            completed: None,
            assigned: 0,
        }
    }

    pub(super) fn next(
        &mut self,
        input: &mut dyn BufRead,
        output: &mut dyn Write,
        work: &str,
        total: usize,
    ) -> Result<Option<Range<usize>>, Error> {
        let completed = self
            .completed
            .map_or_else(|| "null".into(), |id| id.to_string());
        writeln!(
            output,
            "{{\"kind\":\"claim-next\",\"sequence\":{},\"completed_chunk\":{completed}}}",
            self.sequence
        )
        .and_then(|()| output.flush())
        .map_err(|e| failure(e.to_string()))?;
        let mut line = String::new();
        std::io::Read::take(input, 1025)
            .read_line(&mut line)
            .map_err(|e| failure(e.to_string()))?;
        if line.len() > 1024 || !line.ends_with('\n') {
            return Err(failure(
                "CPU work broker disconnected or sent an oversized claim",
            ));
        }
        let fields: Vec<_> = line.trim_end_matches('\n').split('\t').collect();
        if fields.len() != 5 || fields[0] != self.sequence.to_string() || fields[1] != work {
            return Err(failure(
                "CPU work claim sequence or global identity differs",
            ));
        }
        self.sequence += 1;
        if fields[2] == "-" {
            if fields[3..] != ["0", "0"] {
                return Err(failure("terminal CPU work claim has a nonempty range"));
            }
            return Ok(None);
        }
        let number = |value: &str| {
            value
                .parse::<usize>()
                .map_err(|_| failure("invalid CPU work claim integer"))
        };
        let id = number(fields[2])?;
        let start = number(fields[3])?;
        let end = number(fields[4])?;
        let expected = id
            .checked_mul(sources::CHUNK_SIZE)
            .ok_or("missing preparation input")?;
        if start != expected
            || start >= total
            || end != total.min(start.saturating_add(sources::CHUNK_SIZE))
            || self.completed.is_some_and(|previous| id <= previous)
        {
            return Err(failure(
                "CPU work claim is not the next owned fixed-size chunk",
            ));
        }
        self.assigned += end - start;
        self.completed = Some(id);
        eprintln!(
            "nvn: server CPU claimed chunk={id} jobs={start}..{end} chunk_size={} global_jobs={total}",
            sources::CHUNK_SIZE
        );
        Ok(Some(start..end))
    }
}

fn failure(detail: impl Into<String>) -> Error {
    detail.into()
}
