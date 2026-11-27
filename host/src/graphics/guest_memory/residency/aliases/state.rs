//! Owned ordered effects survive prefix publication without borrowing Resources.
use super::*;

#[derive(Default)]
pub(super) struct CutState {
    pub(super) pending: Pending,
    pub(super) measure: bool,
    // Planner-local knowledge of which image representations can be reused
    // by the next operation. Not an accepted range/word or CPU-owner delta.
    pub(super) replicas: replicas::Replicas,
    pub(super) saved_probes: usize,
    pub(super) read_group_hits: usize,
    pub(super) read_group_rows: usize,
    pub(super) read_groups_built: usize,
    pub(super) read_group_declines: usize,
    pub(super) producer_hits: usize,
    pub(super) producer_misses: usize,
    pub(super) producer_ranges_saved: usize,
    pub(super) producer_ranges_written: usize,
    pub(super) writer_proof_hits: usize,
    pub(super) writer_checks: usize,
    pub(super) raw_bridge_groups_skipped: usize,
    pub(super) raw_plane_reuses: usize,
    pub(super) raw_plane_updates: usize,
    pub(super) raw_work_wall_ns: [u64; 4],
    pub(super) mirror_source_ranges: usize,
    pub(super) mirror_stored_ranges: usize,
    pub(super) mirror_ranges: usize,
    pub(super) first_image_reads: usize,
    pub(super) full_image_repairs: usize,
    pub(super) partial_image_repairs: usize,
    pub(super) partial_stale_bytes: u64,
    pub(super) partial_current_bytes: u64,
    pub(super) image_replica_copies: usize,
    pub(super) image_replica_ranges: usize,
}

pub(super) struct Cut<'a> {
    pub(super) accepted: &'a Aliases,
    pub(super) state: &'a mut CutState,
}

impl<'a> Cut<'a> {
    pub(super) fn new(accepted: &'a Aliases, state: &'a mut CutState) -> Self {
        Self { accepted, state }
    }
}

impl CutState {
    pub(super) fn finish(mut self) -> (Pending, replicas::Replicas) {
        self.pending.raw_writes.seal();
        (self.pending, self.replicas)
    }

    pub(super) fn report(&self, programs: usize) {
        if !self.measure {
            return;
        }
        platform::frame_trace::event(
            "nvn_alias",
            format_args!(
                "programs={} saved_range_visits={} ready_group_hits={} ready_group_rows={} ready_groups_built={} ready_group_declines={} ready_group_links_bytes={} producer_hits={} producer_misses={} producer_ranges_saved={} producer_ranges_written={} write_journal_geometries={} writer_proof_hits={} writer_checks={} raw_bridge_groups_skipped={} raw_plane_reuses={} raw_plane_updates={} raw_write_records={} raw_check_wall_ns={} raw_invalidate_wall_ns={} raw_journal_wall_ns={} raw_mutation_wall_ns={} mirror_source_ranges={} mirror_stored_ranges={} mirror_ranges={} image_replica_copies={} image_replica_ranges={} first_image_reads={} full_image_repairs={} partial_image_repairs={} partial_stale_bytes={} partial_current_bytes={}",
                programs,
                self.saved_probes,
                self.read_group_hits,
                self.read_group_rows,
                self.read_groups_built,
                self.read_group_declines,
                self.replicas.group_link_bytes(),
                self.producer_hits,
                self.producer_misses,
                self.producer_ranges_saved,
                self.producer_ranges_written,
                self.pending.image_writes.len(),
                self.writer_proof_hits,
                self.writer_checks,
                self.raw_bridge_groups_skipped,
                self.raw_plane_reuses,
                self.raw_plane_updates,
                self.pending.raw_writes.len(),
                self.raw_work_wall_ns[0],
                self.raw_work_wall_ns[1],
                self.raw_work_wall_ns[2],
                self.raw_work_wall_ns[3],
                self.mirror_source_ranges,
                self.mirror_stored_ranges,
                self.mirror_ranges,
                self.image_replica_copies,
                self.image_replica_ranges,
                self.first_image_reads,
                self.full_image_repairs,
                self.partial_image_repairs,
                self.partial_stale_bytes,
                self.partial_current_bytes,
            ),
        );
    }
}
