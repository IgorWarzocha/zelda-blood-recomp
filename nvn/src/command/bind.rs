//! Texture, image, and sampler handle binds.
//!
//! Narrow binds report `16 + 4n` words of hardware command memory. Images and
//! separate handles report `16 + 8n`. A single image or separate bind reports
//! 24. More than 32 handles is ignored, as in `nvn_api_cmd.c`.

use super::CommandBuffer;
use crate::record::{BindHandles, Body, GuestAddr, Operand};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BindKind {
    Texture,
    Image,
    Sampler,
}

impl CommandBuffer {
    pub fn bind_texture(&mut self, stage: i32, index: i32, handle: u64) {
        self.bind_one(BindKind::Texture, stage, index, handle, 0);
    }

    pub fn bind_image(&mut self, stage: i32, index: i32, handle: u64) {
        self.bind_one(BindKind::Image, stage, index, handle, 24);
    }

    pub fn bind_separate_texture(&mut self, stage: i32, index: i32, handle: u64) {
        self.bind_one(BindKind::Texture, stage, index, handle, 24);
    }

    pub fn bind_separate_sampler(&mut self, stage: i32, index: i32, handle: u64) {
        self.bind_one(BindKind::Sampler, stage, index, handle, 24);
    }

    pub fn bind_textures(&mut self, stage: i32, first: i32, handles: &[u64]) {
        self.bind_array(BindKind::Texture, stage, first, handles, None, false);
    }

    pub fn bind_textures_deferred(
        &mut self,
        stage: i32,
        first: i32,
        source: GuestAddr,
        handles: &[u64],
    ) {
        self.bind_array(
            BindKind::Texture,
            stage,
            first,
            handles,
            Some(source),
            false,
        );
    }

    pub fn bind_images(&mut self, stage: i32, first: i32, handles: &[u64]) {
        self.bind_array(BindKind::Image, stage, first, handles, None, true);
    }

    pub fn bind_images_deferred(
        &mut self,
        stage: i32,
        first: i32,
        source: GuestAddr,
        handles: &[u64],
    ) {
        self.bind_array(BindKind::Image, stage, first, handles, Some(source), true);
    }

    pub fn bind_separate_textures(&mut self, stage: i32, first: i32, handles: &[u64]) {
        self.bind_array(BindKind::Texture, stage, first, handles, None, true);
    }

    pub fn bind_separate_textures_deferred(
        &mut self,
        stage: i32,
        first: i32,
        source: GuestAddr,
        handles: &[u64],
    ) {
        self.bind_array(BindKind::Texture, stage, first, handles, Some(source), true);
    }

    pub fn bind_separate_samplers(&mut self, stage: i32, first: i32, handles: &[u64]) {
        self.bind_array(BindKind::Sampler, stage, first, handles, None, true);
    }

    pub fn bind_separate_samplers_deferred(
        &mut self,
        stage: i32,
        first: i32,
        source: GuestAddr,
        handles: &[u64],
    ) {
        self.bind_array(BindKind::Sampler, stage, first, handles, Some(source), true);
    }

    fn bind_one(&mut self, kind: BindKind, stage: i32, index: i32, handle: u64, hw_bytes: u64) {
        let hw = if hw_bytes == 0 { 20 } else { hw_bytes };
        self.write_bind(kind, stage, index, &[handle], None, hw);
    }

    fn bind_array(
        &mut self,
        kind: BindKind,
        stage: i32,
        first: i32,
        handles: &[u64],
        source: Option<GuestAddr>,
        wide: bool,
    ) {
        if handles.len() > 32 {
            return;
        }
        let hw = if wide {
            16 + 8 * handles.len() as u64
        } else {
            16 + 4 * handles.len() as u64
        };
        self.write_bind(kind, stage, first, handles, source, hw);
    }

    fn write_bind(
        &mut self,
        kind: BindKind,
        stage: i32,
        first: i32,
        handles: &[u64],
        source: Option<GuestAddr>,
        hardware: u64,
    ) {
        let mut stored = [0u64; 32];
        stored[..handles.len()].copy_from_slice(handles);
        let operand = match source {
            Some(source) => Operand::Deferred {
                source,
                captured: stored,
            },
            None => Operand::Immediate(stored),
        };
        let bind = BindHandles {
            stage,
            first,
            count: handles.len() as i32,
            handles: operand,
        };
        let body = match kind {
            BindKind::Texture => Body::BindTex(bind),
            BindKind::Image => Body::BindImg(bind),
            BindKind::Sampler => Body::BindSamp(bind),
        };
        self.push_record(body, Some(hardware));
    }
}
