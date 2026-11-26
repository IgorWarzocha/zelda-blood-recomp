//! One queue incarnation owns the live operands. Only a runnable action
//! borrows the shared caches; its continuation never carries that loan.
use super::super::{prefix_trace, queue::PreparationActor};
use super::*;
use crate::graphics::native_backend::Preparation;

pub(in crate::graphics) struct Caches {
    pub render: render::Cache,
    pub shaders: guest_shaders::State,
}

pub(in crate::graphics::guest_commands) struct Realization<'a> {
    pub queue: u32,
    pub reservation: usize,
    pub samples: Option<&'a nvn::Samples>,
    pub values: &'a BTreeMap<u64, u64>,
    pub device: &'a mut Preparation,
    pub resources: &'a ReadResources,
    pub actor: &'a PreparationActor,
    pub recording_pool: &'a Arc<nvn::RecordingPool>,
    pub modes: DeviceModes,
    pub scene_enabled: bool,
}

impl Realization<'_> {
    pub(super) fn shader_lead(&self) -> guest_shaders::ShaderLead {
        self.actor.caches.borrow().shaders.shader_lead()
    }

    /// A checkpoint owns only this continuation's cursor and retained inputs.
    /// It does not seal, submit, sample or release any guest operation.
    pub(in crate::graphics::guest_commands) fn preempt(&self) -> bool {
        let preempt = self.actor.preempt(self.queue);
        if preempt && prefix_trace::issue(self.queue) {
            prefix_trace::event(format_args!(
                "edge=admission-preempt queue_identity={} reservation={}",
                self.queue, self.reservation,
            ));
        }
        preempt
    }

    pub(super) fn wait_reservation(&self) -> Option<usize> {
        super::super::prefix_trace::tracks(self.queue).then_some(self.reservation)
    }

    pub(in crate::graphics::guest_commands) fn run<T>(
        &mut self,
        run: impl FnOnce(&mut Realize<'_>) -> T,
    ) -> T {
        prefix_trace::realizing(self.queue, self.reservation, || {
            let mut caches = self.actor.caches.borrow_mut();
            let Caches { render, shaders } = &mut *caches;
            run(&mut Realize {
                queue: self.queue,
                samples: self.samples,
                values: self.values,
                device: self.device,
                resources: self.resources,
                shaders,
                render,
                recording_pool: self.recording_pool,
                modes: self.modes,
                scene_enabled: self.scene_enabled,
            })
        })
    }
}

pub(in crate::graphics::guest_commands) async fn yield_owner() {
    let mut yielded = false;
    std::future::poll_fn(|cx| {
        if std::mem::replace(&mut yielded, true) {
            std::task::Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        }
    })
    .await;
}
