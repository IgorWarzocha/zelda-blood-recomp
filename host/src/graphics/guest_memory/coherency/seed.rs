//! Immutable upload receipts are available before command recording. A seed
//! records those same source/destination spans after the CPU proof loan ends.
use super::{super::raw_words::SeedRange, staging::Payload, *};
use std::{collections::VecDeque, sync::Weak};

pub(super) struct Seed {
    ranges: Vec<(nvn::PhysicalSlice, nvn::PhysicalSlice)>,
    pub(super) physical: Vec<SeedRange>,
    pub(super) stamps: Vec<(SourceRange, Option<Arc<CpuSourceStamp>>)>,
}

impl Seed {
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
                Payload::Upload(src) => (src, None),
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

#[derive(Default)]
pub(super) struct SmallSeeds(VecDeque<Arc<Vec<u8>>>);

impl SmallSeeds {
    fn retain(&mut self, bytes: Vec<u8>) -> Option<Weak<Vec<u8>>> {
        // Move only already-materialized scalar-sized CPU captures. The FIFO
        // owns at most 4 MiB of payload; provenance itself cannot pin it.
        if bytes.capacity() > 4 * 1024 {
            return None;
        }
        if self.0.len() == 1024 {
            self.0.pop_front();
        }
        let bytes = Arc::new(bytes);
        let weak = Arc::downgrade(&bytes);
        self.0.push_back(bytes);
        Some(weak)
    }
}
