//! Render-target, viewport, and shading-rate records.

use super::{CounterCompare, GuestAddr, TextureSerial};

/// Logical view of the 16-byte guest texture view. Not an in-guest overlay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextureView {
    pub base_level: u8,
    pub levels: u8,
    pub min_layer: u16,
    pub layers: u16,
    pub format: u16,
    pub target: u8,
    pub swizzle: [u8; 4],
    pub depth_stencil_mode: u8,
    pub set_levels: bool,
    pub set_layers: bool,
    pub set_format: bool,
    pub set_target: bool,
    pub set_swizzle: bool,
    pub set_depth_stencil_mode: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub near: f32,
    pub far: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AttachedTexture {
    pub serial: TextureSerial,
    pub view: Option<TextureView>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SetRenderTargets {
    pub count: i32,
    pub color: [Option<AttachedTexture>; 8],
    pub depth: Option<AttachedTexture>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClearColor {
    pub index: i32,
    pub mask: i32,
    pub rgba: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClearDepthStencil {
    pub depth: f32,
    pub depth_mask: i32,
    pub stencil: i32,
    pub stencil_mask: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewports {
    pub first: i32,
    pub count: i32,
    pub viewports: [Viewport; 16],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Scissor {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthRange {
    pub near: f32,
    pub far: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Flag {
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RenderCondition {
    pub compare: CounterCompare,
    pub address: GuestAddr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindShadingRateImage {
    pub texture: TextureSerial,
    pub view: Option<TextureView>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShadingRatePalette {
    pub packed: u64,
    pub index: u32,
    pub enabled: bool,
}
