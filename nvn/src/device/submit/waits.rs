//! Preserve wait positions as linked Programs acquire physical auxiliaries.
use super::{Context, Error, Submission, vk};

/// Keep earlier independent graphics groups before the first relevant wait.
/// One driver call and one graphics completion still cover the full prefix.
pub(in crate::device) fn queue(
    ctx: &Context,
    buffers: &[vk::CommandBufferSubmitInfo<'_>],
    waits: &[(usize, vk::SemaphoreSubmitInfo<'_>)],
    epoch_before_first_wait: bool,
    epoch: bool,
    signals: &[vk::SemaphoreSubmitInfo<'_>],
    value: u64,
) -> Result<(), vk::Result> {
    let offset = |index| index + usize::from(epoch && (index != 0 || epoch_before_first_wait));
    if waits.is_empty() || waits.len() == 1 && offset(waits[0].0) == 0 {
        let wait = waits.first().map(|(_, wait)| wait);
        let batch = [vk::SubmitInfo2::default()
            .command_buffer_infos(buffers)
            .wait_semaphore_infos(wait.map(std::slice::from_ref).unwrap_or_default())
            .signal_semaphore_infos(signals)];
        return unsafe { ctx.renderer.submit(&batch, vk::Fence::null(), value) };
    }
    let mut batches = Vec::with_capacity(waits.len() + 1);
    let mut infos = Vec::with_capacity(waits.len());
    infos.extend(waits.iter().map(|(_, info)| *info));
    let start = offset(waits[0].0);
    if start != 0 {
        batches.push(vk::SubmitInfo2::default().command_buffer_infos(&buffers[..start]));
    }
    let mut i = 0;
    while i < waits.len() {
        let start = waits[i].0;
        let end = i + waits[i..].partition_point(|(index, _)| *index == start);
        let next = waits.get(end).map(|(index, _)| offset(*index));
        let commands = &buffers[offset(start)..next.unwrap_or(buffers.len())];
        let mut batch = vk::SubmitInfo2::default()
            .command_buffer_infos(commands)
            .wait_semaphore_infos(&infos[i..end]);
        if next.is_none() {
            batch = batch.signal_semaphore_infos(signals);
        }
        batches.push(batch);
        i = end;
    }
    unsafe { ctx.renderer.submit(&batches, vk::Fence::null(), value) }
}

/// Multiple completion points, one actual driver call. At each boundary the
/// preceding group signals its own value; waits at that position belong to
/// the following group. A semaphore is signalled at most once per SubmitInfo.
pub(in crate::device) fn queue_points(
    ctx: &Context,
    buffers: &[vk::CommandBufferSubmitInfo<'_>],
    waits: &[(usize, vk::SemaphoreSubmitInfo<'_>)],
    epoch_before_first_wait: bool,
    epoch: bool,
    points: &[(usize, vk::SemaphoreSubmitInfo<'_>)],
    signals: &[vk::SemaphoreSubmitInfo<'_>],
    value: u64,
) -> Result<(), vk::Result> {
    let offset = |index| index + usize::from(epoch && (index != 0 || epoch_before_first_wait));
    let infos: Vec<_> = waits.iter().map(|(_, info)| *info).collect();
    let mut batches = Vec::with_capacity(waits.len() + points.len() + 1);
    let mut next_wait = 0;
    let mut next_point = 0;
    let mut start = 0;
    while start < buffers.len() {
        let first_wait = next_wait;
        while waits
            .get(next_wait)
            .is_some_and(|(at, _)| offset(*at) == start)
        {
            next_wait += 1;
        }
        // Both lists already own increasing physical positions. Emit their
        // next shared boundary directly; waits at it apply to the next group.
        let end = buffers
            .len()
            .min(
                waits
                    .get(next_wait)
                    .map_or(buffers.len(), |(at, _)| offset(*at)),
            )
            .min(points.get(next_point).map_or(buffers.len(), |(at, _)| *at));
        debug_assert!(end > start);
        let mut batch = vk::SubmitInfo2::default()
            .command_buffer_infos(&buffers[start..end])
            .wait_semaphore_infos(&infos[first_wait..next_wait]);
        if let Some((_, signal)) = points.get(next_point).filter(|(at, _)| *at == end) {
            batch = batch.signal_semaphore_infos(std::slice::from_ref(signal));
            next_point += 1;
        } else if end == buffers.len() && next_wait == waits.len() {
            batch = batch.signal_semaphore_infos(signals);
            batches.push(batch);
            return unsafe { ctx.renderer.submit(&batches, vk::Fence::null(), value) };
        }
        batches.push(batch);
        start = end;
    }
    // A genuine terminal wait follows the last command. If a point at the
    // end must precede it, this empty group carries that original wait only.
    batches.push(
        vk::SubmitInfo2::default()
            .wait_semaphore_infos(&infos[next_wait..])
            .signal_semaphore_infos(signals),
    );
    unsafe { ctx.renderer.submit(&batches, vk::Fence::null(), value) }
}

pub(in crate::device) type Wait = (usize, vk::SemaphoreSubmitInfo<'static>);

pub(in crate::device) struct Waits(Vec<Wait>);

impl Waits {
    pub(in crate::device) fn new_with_limit(
        timeline: &std::sync::Arc<crate::timeline::Timeline>,
        submitted: u64,
        count: usize,
        leading: Option<&Submission>,
        interior: &[(usize, Submission)],
    ) -> Result<Self, Error> {
        let mut max_wait: Option<vk::SemaphoreSubmitInfo<'static>> = None;
        let mut previous = 0;
        for (before, producer) in leading.into_iter().map(|producer| (0, producer)).chain(
            interior
                .iter()
                .map(|(before, producer)| (*before, producer)),
        ) {
            if before < previous || before > count || producer.value() > submitted {
                return Err(Error::Invalid("graphics wait position or producer"));
            }
            if !std::sync::Arc::ptr_eq(timeline, &producer.timeline) {
                return Err(Error::WrongDevice);
            }
            previous = before;
            let wait = vk::SemaphoreSubmitInfo::default()
                .semaphore(timeline.semaphore)
                .value(producer.value())
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS);
            // Every producer here lives on this same single graphics timeline
            // (value <= submitted). Hoisting interior same-timeline
            // waits to position 0 preserves FIFO execution and memory ordering
            // while eliminating interior VkSubmitInfo2 splits.
            if max_wait.is_none_or(|prior| wait.value > prior.value) {
                max_wait = Some(wait);
            }
        }
        Ok(Self(
            max_wait.map(|wait| vec![(0, wait)]).unwrap_or_default(),
        ))
    }

    pub(in crate::device) fn remap(&mut self, position: impl Fn(usize) -> usize) {
        for (at, _) in &mut self.0 {
            *at = position(*at);
        }
    }

    pub(in crate::device) fn positions(&mut self) -> impl FnMut(usize, usize) + '_ {
        let mut waits = self.0.iter_mut().peekable();
        move |before, output| {
            while let Some((at, _)) = waits.next_if(|(at, _)| *at == before) {
                *at = output;
            }
        }
    }

    pub(in crate::device) fn into_inner(self) -> Vec<Wait> {
        self.0
    }
}
