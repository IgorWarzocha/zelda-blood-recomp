//! JSONL broker records, separate from content-addressed preparation records.
use super::*;
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Serialize)]
pub(in crate::stream) struct File {
    path: String,
    sha256: String,
}

pub(super) fn files(entries: Vec<(PathBuf, [u8; 32])>) -> Result<Vec<File>, Error> {
    entries
        .into_iter()
        .map(|(path, sha)| {
            Ok(File {
                path: path
                    .into_os_string()
                    .into_string()
                    .map_err(|_| "non-UTF8 preparation path")?,
                sha256: hex(&sha),
            })
        })
        .collect()
}

#[derive(Serialize)]
pub(in crate::stream) struct Product {
    pub(super) fingerprint: String,
    pub(super) files: Vec<File>,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(in crate::stream) enum State {
    Alias,
    Cold { inputs: Vec<String> },
    Warm(Product),
    Ready(Product),
    Typed { files: Vec<File> },
    Unavailable { detail: Error },
}

#[derive(Serialize)]
pub(in crate::stream) struct Owner {
    pub(in crate::stream) canonical: String,
    pub(in crate::stream) source: String,
}

#[derive(Serialize)]
pub(in crate::stream) struct Candidate {
    pub(in crate::stream) originals: Vec<String>,
    pub(in crate::stream) profile_groups: BTreeSet<usize>,
}

#[derive(Serialize)]
pub(in crate::stream) struct Plan {
    pub(in crate::stream) index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::stream) request: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::stream) archive_stage: Option<&'static str>,
    #[serde(flatten)]
    pub(in crate::stream) owner: Option<Owner>,
    #[serde(flatten)]
    pub(in crate::stream) candidate: Option<Candidate>,
    #[serde(flatten)]
    pub(in crate::stream) state: State,
}

#[derive(Serialize)]
pub(super) struct Compiled {
    pub(super) canonical: String,
    #[serde(flatten)]
    pub(super) state: State,
}

pub(in crate::stream) fn write(output: &mut dyn Write, row: &impl Serialize) -> Result<(), Error> {
    let line = serde_json::to_string(row).map_err(|e| e.to_string())?;
    super::super::publication::write(output, &line)
}
