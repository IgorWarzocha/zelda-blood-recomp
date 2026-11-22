//! Owned ordered effects survive prefix publication without borrowing Resources.
use super::*;

#[derive(Default)]
pub(super) struct CutState {
    pub(super) pending: Pending,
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
    pub(super) authority_splice_calls: usize,
    pub(super) authority_splice_removed: usize,
    pub(super) authority_splice_inserted: usize,
    pub(super) authority_splice_retained: usize,
    pub(super) raw_plane_reuses: usize,
    pub(super) raw_plane_updates: usize,
    pub(super) raw_work_wall_ns: [u64; 4],
    pub(super) mirror_source_ranges: usize,
    pub(super) mirror_ranges: usize,
    pub(super) image_replica_copies: usize,
    pub(super) image_replica_ranges: usize,
    pub(super) mirror_splice_calls: usize,
    pub(super) mirror_splice_removed: usize,
    pub(super) mirror_splice_inserted: usize,
    pub(super) mirror_splice_retained: usize,
}

pub(super) struct Cut<'a> {
    pub(super) accepted: &'a Aliases,
    pub(super) state: CutState,
}

impl<'a> Cut<'a> {
    pub(super) fn new(accepted: &'a Aliases, state: CutState) -> Self {
        Self { accepted, state }
    }

    pub(super) fn detach(self) -> CutState {
        self.state
    }
}

impl CutState {
    pub(super) fn report(&self, programs: usize) {
        platform::frame_trace::event(
            "nvn_alias",
            format_args!(
                "programs={} saved_range_visits={} ready_group_hits={} ready_group_rows={} ready_groups_built={} ready_group_declines={} ready_group_cache_bytes={} producer_hits={} producer_misses={} producer_ranges_saved={} producer_ranges_written={} write_journal_geometries={} writer_proof_hits={} writer_checks={} authority_splice_calls={} authority_splice_removed={} authority_splice_inserted={} authority_splice_retained={} raw_plane_reuses={} raw_plane_updates={} raw_write_records={} raw_check_wall_ns={} raw_invalidate_wall_ns={} raw_journal_wall_ns={} raw_mutation_wall_ns={} mirror_source_ranges={} mirror_ranges={} image_replica_copies={} image_replica_ranges={} mirror_splice_calls={} mirror_splice_removed={} mirror_splice_inserted={} mirror_splice_retained={}",
                programs,
                self.saved_probes,
                self.read_group_hits,
                self.read_group_rows,
                self.read_groups_built,
                self.read_group_declines,
                self.pending.replicas.group_cache_bytes(),
                self.producer_hits,
                self.producer_misses,
                self.producer_ranges_saved,
                self.producer_ranges_written,
                self.pending.image_writes.len(),
                self.writer_proof_hits,
                self.writer_checks,
                self.authority_splice_calls,
                self.authority_splice_removed,
                self.authority_splice_inserted,
                self.authority_splice_retained,
                self.raw_plane_reuses,
                self.raw_plane_updates,
                self.pending.raw_writes.len(),
                self.raw_work_wall_ns[0],
                self.raw_work_wall_ns[1],
                self.raw_work_wall_ns[2],
                self.raw_work_wall_ns[3],
                self.mirror_source_ranges,
                self.mirror_ranges,
                self.image_replica_copies,
                self.image_replica_ranges,
                self.mirror_splice_calls,
                self.mirror_splice_removed,
                self.mirror_splice_inserted,
                self.mirror_splice_retained,
            ),
        );
    }
}
