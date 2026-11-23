//! Reader visibility is a stage-specific proof. A transfer acquire does not
//! publish the same bytes to shader or attachment readers.
use crate::{RateBinding, execute::ImageUse, rate::RateIdentity, surface::Transfer};
use ash::vk;
use std::collections::HashMap;

#[derive(Clone, Copy)]
enum Visibility {
    AllReaders,
    CopyReaders,
    OtherReader,
    Written,
}

#[derive(Default)]
pub(super) struct Images {
    visibility: HashMap<vk::Image, Visibility>,
    rate_products: HashMap<vk::Image, Vec<RateIdentity>>,
}

const MAX_RATE_SOURCES: usize = 64;
const MAX_RATE_PLANS_PER_SOURCE: usize = 16;

impl Images {
    pub(super) fn reader_ready(&self, use_: &ImageUse) -> bool {
        matches!(
            self.visibility.get(&use_.surface.0.handle),
            Some(Visibility::AllReaders)
        ) || use_.shader_read && !self.visibility.contains_key(&use_.surface.0.handle)
    }

    // Returns published shader reads, scoped acquires, and attachment acquires removed.
    pub(super) fn launch(
        &mut self,
        cmd: vk::CommandBuffer,
        uses: &[ImageUse],
        continue_rendering: bool,
    ) -> [u64; 3] {
        let mut work = [0; 3];
        for use_ in uses {
            let image = &use_.surface.0;
            let write = use_.writes();
            if continue_rendering && use_.attachment_only {
                // Attachment accesses are raster ordered inside one instance.
                work[2] += 1;
            } else if !write && use_.shader_read && !self.visibility.contains_key(&image.handle) {
                work[0] += 1;
                // Preserve absence: the producer published only shader visibility.
                continue;
            } else if write || !self.reader_ready(use_) {
                let (stages, access) = if write {
                    work[1] += 1;
                    (use_.stages, use_.access)
                } else {
                    (
                        vk::PipelineStageFlags2::ALL_COMMANDS,
                        vk::AccessFlags2::MEMORY_READ,
                    )
                };
                image.barrier(cmd, false, stages, access);
            }
            if write {
                self.write(image.handle);
            } else {
                self.visibility.insert(image.handle, Visibility::AllReaders);
            }
        }
        work
    }

    pub(super) fn write(&mut self, image: vk::Image) {
        self.rate_products.remove(&image);
        self.visibility.insert(image, Visibility::Written);
    }

    pub(super) fn begin_rate_segment(&mut self) {
        self.rate_products.clear();
    }

    /// Called after admitting the current draw's image effects. Only this
    /// primary's ordered conversions are evidence of an attachment version;
    /// a retained physical pass or accepted writer value isn't one.
    pub(super) fn prepare_rate(&mut self, cmd: vk::CommandBuffer, rate: &RateBinding) -> bool {
        let source = rate.source().surface().0.handle;
        if self
            .rate_products
            .get(&source)
            .is_some_and(|plans| plans.iter().any(|product| product.matches(rate)))
        {
            return false;
        }
        rate.convert(cmd);
        // If this draw is itself a possible writer of the source, do not
        // lend the pre-draw conversion to the next scope. Whole-image write
        // invalidation also covers writes through another level/layer view.
        if !matches!(self.visibility.get(&source), Some(Visibility::Written))
            && (self.rate_products.len() < MAX_RATE_SOURCES
                || self.rate_products.contains_key(&source))
        {
            let plans = self.rate_products.entry(source).or_default();
            if plans.len() < MAX_RATE_PLANS_PER_SOURCE {
                plans.push(rate.identity());
            }
        }
        true
    }

    pub(super) fn copy_read(&mut self, image: vk::Image) {
        self.read(image, true);
    }

    pub(super) fn other_read(&mut self, image: vk::Image) {
        self.read(image, false);
    }

    fn read(&mut self, image: vk::Image, copy: bool) {
        let previous = self.visibility.get(&image).copied();
        let next = match previous {
            Some(ready @ (Visibility::AllReaders | Visibility::CopyReaders)) => ready,
            _ if copy => Visibility::CopyReaders,
            _ => Visibility::OtherReader,
        };
        self.visibility.insert(image, next);
    }

    pub(super) fn copied(&self, image: vk::Image) -> Option<Transfer> {
        matches!(
            self.visibility.get(&image),
            Some(Visibility::AllReaders | Visibility::CopyReaders)
        )
        .then_some(Transfer::Read)
    }
}
