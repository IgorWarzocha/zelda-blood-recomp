use super::*;

impl Coherence {
    pub(in crate::graphics::guest_memory) fn import_image(
        &mut self,
        aliases: &mut residency::Aliases,
        device: &mut nvn::Device,
        space: &SharedSpace,
        pool: &Arc<Pool>,
        start: u64,
        size: u64,
    ) -> Result<(), BootFault> {
        let physical = pool.cpu_slice(start, size)?.address();
        let gaps = aliases.unowned(physical..add(physical, size)?);
        let mut staged = Staging::new(device);
        if !gaps.is_empty() {
            let mut memory = locked_space(space)?;
            let mut observation = memory.cpu_write_observation();
            for gap in gaps {
                let range = start + (gap.start - physical)..start + (gap.end - physical);
                if !memory.readable(GuestAddr::new(range.start), range.end - range.start) {
                    return Err(fault(("unreadable NVN image seed", range)));
                }
                let pages = (range.start & !(PAGE_SIZE - 1))..range.end;
                if self.raw.overlaps(range.clone()).next().is_some()
                    || self.images.range(pages).any(|(_, images)| {
                        images.iter().any(|i| {
                            i.parts.iter().any(|part| {
                                part.cpu.start < range.end && part.cpu.end > range.start
                            })
                        })
                    })
                {
                    return Err(fault(
                        "guarded image backing has a GPU producer missing from its physical alias ledger",
                    ));
                }
                self.capture(
                    &mut memory,
                    pool,
                    range,
                    true,
                    &mut observation,
                    &mut staged,
                )?;
            }
        }
        if let Some(seed) = Self::seed(device, staged)? {
            device.submit(&[seed.work]).map_err(fault)?;
            for span in seed.physical {
                aliases.cpu_seed(span);
            }
            self.commit_seed(seed.stamps);
        }
        Ok(())
    }
}
