//! Preserve wait positions as linked Programs acquire physical auxiliaries.
use super::{Device, Error, Submission, vk};

pub(in crate::device) type Wait = (usize, vk::SemaphoreSubmitInfo<'static>);

pub(super) struct Waits(Vec<Wait>);

impl Waits {
    pub(super) fn new(
        device: &Device,
        count: usize,
        leading: Option<&Submission>,
        interior: &[(usize, Submission)],
    ) -> Result<Self, Error> {
        let mut waits: Vec<Wait> = Vec::new();
        let mut previous = 0;
        for (before, producer) in leading.into_iter().map(|producer| (0, producer)).chain(
            interior
                .iter()
                .map(|(before, producer)| (*before, producer)),
        ) {
            if before < previous || before > count || producer.value() > device.submitted {
                return Err(Error::Invalid("graphics wait position or producer"));
            }
            previous = before;
            let wait = device.queue_wait_info(producer)?;
            if let Some((at, prior)) = waits.last_mut() {
                // Every later batch is already in an earlier wait's scope.
                if prior.value >= wait.value {
                    continue;
                }
                if *at == before {
                    *prior = wait;
                    continue;
                }
            }
            waits.push((before, wait));
        }
        Ok(Self(waits))
    }

    pub(super) fn remap(&mut self, position: impl Fn(usize) -> usize) {
        for (at, _) in &mut self.0 {
            *at = position(*at);
        }
    }

    pub(super) fn positions(&mut self) -> impl FnMut(usize, usize) + '_ {
        let mut waits = self.0.iter_mut().peekable();
        move |before, output| {
            while let Some((at, _)) = waits.next_if(|(at, _)| *at == before) {
                *at = output;
            }
        }
    }

    pub(super) fn into_inner(self) -> Vec<Wait> {
        self.0
    }
}
