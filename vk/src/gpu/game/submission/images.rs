//! Native image owners follow their last real body, not unrelated preparation.
use super::{GameRenderer, Release};
use crate::Error;
use ash::vk;

impl GameRenderer {
    /// After sealing/submitting all uses, an absent image footprint means its
    /// actual last use already retired. Its checked prefix remains a GPU queue
    /// dependency even though the per-image receipt no longer exists.
    pub(in crate::gpu::game) fn image_handoff_submission(
        &self,
        image: vk::Image,
    ) -> Option<super::Submitted> {
        self.submissions
            .image_uses
            .get(&image)
            .copied()
            .or_else(|| {
                (self.submissions.completed != 0).then_some(super::Submitted {
                    owner: self.lifetime.owner,
                    value: self.submissions.completed,
                })
            })
    }

    pub(in crate::gpu::game) fn note_image_uses(
        &mut self,
        command: vk::CommandBuffer,
        images: impl IntoIterator<Item = vk::Image>,
    ) {
        let batch = self
            .submissions
            .recording
            .as_mut()
            .expect("image use requires recording");
        assert_eq!(
            batch.command, command,
            "image use belongs to its actual body"
        );
        batch.images.extend(images);
    }

    pub(in crate::gpu::game) fn defer_image_release(
        &mut self,
        image: vk::Image,
        release: impl FnOnce(&ash::Device) + Send + 'static,
    ) -> Result<(), Error> {
        if self.is_faulted()
            || self
                .submissions
                .recording
                .as_ref()
                .is_some_and(|batch| batch.images.contains(&image))
        {
            self.defer_release(release);
            return Ok(());
        }
        let release: Release = Box::new(release);
        if let Some(sealed) = self
            .submissions
            .sealed
            .iter_mut()
            .rev()
            .find(|sealed| sealed.batch.images.contains(&image))
        {
            sealed.batch.releases.push(release);
            return Ok(());
        }
        let last = self.submissions.image_uses.get(&image).copied();
        if last.is_some_and(|token| token.value() > self.submissions.progress_values().1) {
            if let Err(error) = self.poll_completed() {
                self.defer_release(release);
                return Err(error);
            }
        }
        if let Some(last) =
            last.filter(|token| token.value() > self.submissions.progress_values().1)
        {
            let at = self
                .submissions
                .releases
                .iter()
                .position(|(value, _)| *value > last.value())
                .unwrap_or(self.submissions.releases.len());
            self.submissions
                .releases
                .insert(at, (last.value(), release));
        } else {
            release(&self.logical.device);
        }
        Ok(())
    }
}
