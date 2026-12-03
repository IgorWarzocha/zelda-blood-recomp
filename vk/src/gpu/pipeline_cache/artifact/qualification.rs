use super::*;
use std::{collections::HashMap, io};

#[derive(Default)]
pub(super) struct Witnesses {
    pub(super) members: HashMap<[u8; 32], i64>,
    pub(super) accepted: usize,
    pub(super) rejected: usize,
}

pub(in crate::gpu) struct Member {
    pub(super) witnesses: Arc<Mutex<Witnesses>>,
    pub(super) key: [u8; 32],
    pub(super) checksum: Option<i64>,
    pub(super) seeded_bytes: usize,
}

impl Member {
    pub(in crate::gpu) fn require_probe(&self, cache_only: bool) -> Result<(), vk::Result> {
        if cache_only && self.checksum.is_some() {
            return Ok(());
        }
        self.reject();
        Err(vk::Result::PIPELINE_COMPILE_REQUIRED)
    }

    pub(in crate::gpu) fn accept(
        &self,
        device: &ash::Device,
        cache: vk::PipelineCache,
        feedback: &[vk::PipelineCreationFeedback],
        result: Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)>,
    ) -> Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)> {
        use vk::PipelineCreationFeedbackFlags as F;
        let hit = F::VALID | F::APPLICATION_PIPELINE_CACHE_HIT;
        let app_hit = !feedback.is_empty() && feedback.iter().all(|f| f.flags.contains(hit));
        let measured = (result.is_ok() && app_hit)
            .then(|| store::snapshot_size(device, cache).ok())
            .flatten();
        // RADV's opaque export uses 8-byte inter-object alignment. Raw-to-
        // typed replacements keep their serialized object sizes; order alone
        // can move <=7 trailing padding bytes. A missing shader imported from
        // Mesa's disk cache adds a full serializable object, not just padding.
        let seed_only = measured.is_some_and(|size| size.abs_diff(self.seeded_bytes) < 8);
        match result {
            Ok(pipelines) if seed_only => {
                let mut report = self.witnesses.lock().unwrap_or_else(|e| e.into_inner());
                let checksum = self.checksum.expect("accepted cache had a qualified seed");
                if report
                    .members
                    .insert(self.key, checksum)
                    .is_some_and(|old| old != checksum)
                {
                    report.rejected += 1;
                }
                report.accepted += feedback.len();
                Ok(pipelines)
            }
            Ok(pipelines) => {
                if self.reject() <= 8 {
                    eprintln!(
                        "vk.pipeline_cache domain_probe_rejected bucket={} app_hit={app_hit} seed_bytes={} exported_bytes={measured:?}",
                        hex(&self.key),
                        self.seeded_bytes,
                    );
                }
                retry::destroy(device, &pipelines);
                Err((Vec::new(), vk::Result::PIPELINE_COMPILE_REQUIRED))
            }
            Err(error) => {
                self.reject();
                Err(error)
            }
        }
    }

    fn reject(&self) -> usize {
        let mut report = self.witnesses.lock().unwrap_or_else(|e| e.into_inner());
        report.rejected += 1;
        report.rejected
    }
}

/// Startup-only verification of successful application-cache hits, each using
/// an independent Vulkan cache opened from a committed database row.
///
/// Join all candidate work before sealing or dropping the guard. The producer
/// owns the exact request domain and must only seal after all its jobs passed.
pub struct DomainVerification<'a> {
    pub(super) owner: &'a DeviceArtifacts,
    pub(super) witnesses: Arc<Mutex<Witnesses>>,
}

impl DomainVerification<'_> {
    /// Publish a proof for the entire exact producer domain, not title coverage
    /// or per-device executable residency.
    pub fn seal(self, domain: &[u8; 32], producer_complete: bool) -> io::Result<Option<usize>> {
        let report = self.witnesses.lock().unwrap_or_else(|e| e.into_inner());
        eprintln!(
            "vk.pipeline_cache domain_verify app_hits={} rejected={} buckets={}",
            report.accepted,
            report.rejected,
            report.members.len(),
        );
        if !producer_complete || report.accepted == 0 || report.rejected != 0 {
            return Ok(None);
        }
        let published = self.owner.store.seal(
            domain,
            report.accepted,
            report
                .members
                .iter()
                .map(|(&key, &checksum)| (key, checksum)),
        )?;
        Ok(published.then_some(report.accepted))
    }
}

impl Drop for DomainVerification<'_> {
    fn drop(&mut self) {
        self.owner.end_verification();
    }
}
