//! Immutable upload receipts are available before command recording. A seed
//! records those same source/destination spans after the CPU proof loan ends.
use super::{
    super::raw_words::{SeedRange, SmallSeed},
    staging::Payload,
    *,
};

pub(super) struct Seed {
    ranges: Vec<(nvn::PhysicalSlice, nvn::PhysicalSlice)>,
    pub(super) physical: Vec<SeedRange>,
    pub(super) stamps: sources::Updates,
}

impl Seed {
    pub(super) fn admit_mapped(&self, device: &mut nvn::Device) -> Result<bool, BootFault> {
        // The opt-in video trace needs a separate receipt at this exact cut.
        if crate::media_calls::video_trace::active() {
            return Ok(false);
        }
        device.admit_mapped_uploads(&self.ranges).map_err(fault)
    }

    pub(super) fn trace_video(&self, receipt: &nvn::Submission) {
        crate::media_calls::video_trace::seeds(
            receipt.value(),
            self.physical
                .iter()
                .map(|s| (s.start, s.range.start, s.range.end - s.range.start)),
        );
    }

    pub(super) fn take_ranges(&mut self) -> Vec<(nvn::PhysicalSlice, nvn::PhysicalSlice)> {
        std::mem::take(&mut self.ranges)
    }

    pub(super) fn record_ranges(
        device: &nvn::Device,
        ranges: &[(nvn::PhysicalSlice, nvn::PhysicalSlice)],
    ) -> Result<nvn::Program, BootFault> {
        device
            .compile(|r| {
                for (source, destination) in ranges {
                    r.copy_physical(source, destination, source.size())?;
                }
                Ok(())
            })
            .map_err(fault)
    }

    pub(super) fn record(&self, device: &nvn::Device) -> Result<nvn::Program, BootFault> {
        device
            .compile(|r| {
                for (source, destination) in &self.ranges {
                    r.copy_physical(source, destination, source.size())?;
                }
                Ok(())
            })
            .map_err(fault)
    }

    pub(super) fn record_linkable(&self, device: &nvn::Device) -> Result<nvn::Program, BootFault> {
        device
            .compile_linkable(|r| {
                for (source, destination) in &self.ranges {
                    r.copy_physical(source, destination, source.size())?;
                }
                Ok(())
            })
            .map_err(fault)
    }
}

impl Coherence {
    pub(super) fn seed(
        &mut self,
        device: &nvn::Device,
        space: &SharedSpace,
        staged: Staging,
    ) -> Result<Option<Seed>, BootFault> {
        if staged.runs.is_empty() {
            return Ok(None);
        }
        let mut seed = Seed {
            ranges: Vec::with_capacity(staged.runs.len()),
            physical: Vec::with_capacity(staged.runs.len()),
            stamps: staged.stamps,
        };
        for run in staged.runs {
            let dst = run.pool.cpu_slice(run.start, run.payload.len())?;
            let (src, small) = match run.payload {
                Payload::Small(bytes) => {
                    let captured = device.capture_upload(bytes.len(), fault, |out| {
                        Ok(out.write_copy_of_slice(&bytes))
                    })?;
                    (captured, self.small_seeds.retain(bytes))
                }
                Payload::Upload(src) => (src, SmallSeed::NotSmall),
            };
            let physical = dst.address()..dst.address() + dst.size();
            seed.physical.push(SeedRange::new(
                physical,
                run.start,
                space,
                src.upload_witness(),
                run.proofs,
                small,
            ));
            seed.ranges.push((src, dst));
        }
        Ok(Some(seed))
    }
}
