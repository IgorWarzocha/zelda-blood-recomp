//! Replay draws and dispatches on the open device.

use ash::vk;

use super::dispatch;
use super::draw;
use super::session::Session;
use super::sync;
use crate::error::Error;
use crate::record::Call;

impl Session {
    pub(crate) fn execute(&mut self, calls: &[Call], fence: u64) -> Result<(), Error> {
        self.step = "execute";
        let draws: Vec<u32> = calls
            .iter()
            .filter_map(|call| match call {
                Call::Draw(vertices) => Some(*vertices),
                _ => None,
            })
            .collect();
        let groups: Vec<[u32; 3]> = calls
            .iter()
            .filter_map(|call| match call {
                Call::Dispatch { x, y, z } => Some([*x, *y, *z]),
                _ => None,
            })
            .collect();
        let value = self.sync.value(fence);
        if draws.is_empty() && groups.is_empty() {
            return self.sync.submit(
                &self.logical.device,
                self.logical.queue,
                vk::CommandBuffer::null(),
                value,
                false,
                false,
            );
        }
        self.begin()?;
        if !draws.is_empty() {
            record_draws(self, &draws);
        }
        for group in groups {
            dispatch::stamp(
                &self.logical.device,
                self.logical.command,
                self.pipelines.compute,
                self.pipelines.compute_layout,
                self.pipelines.set,
                group,
            );
        }
        self.end()?;
        self.sync.submit(
            &self.logical.device,
            self.logical.queue,
            self.logical.command,
            value,
            false,
            false,
        )
    }
}

fn record_draws(session: &mut Session, draws: &[u32]) {
    let device = &session.logical.device;
    let command = session.logical.command;
    let old = session.target.layout;
    let src = match old {
        vk::ImageLayout::UNDEFINED => (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE),
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL => (
            vk::PipelineStageFlags2::TRANSFER,
            vk::AccessFlags2::TRANSFER_READ,
        ),
        _ => (
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        ),
    };
    if old != vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL {
        sync::image(
            device,
            command,
            session.target.image,
            old,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            src.0,
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            src.1,
            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            1,
            1,
        );
        session.target.layout = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
    }
    let vertices = draws.iter().copied().sum();
    draw::triangle(
        device,
        command,
        session.pipelines.graphics,
        session.target.view,
        session.target.extent,
        vertices,
        [0.0, 0.0, 0.0, 1.0],
    );
}
