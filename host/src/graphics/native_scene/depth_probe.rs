//! Exact observed first main-view depth source, not a resolution heuristic.
use crate::graphics::guest_shaders::StagePacket;
use nvn::{
    Device, Draw, PhysicalSlice, Program, Surface, WeakSurface, abi as vk,
    scene::{SceneOrigin, WORLD_DEPTH_C3_BYTES, WorldDepthRead},
};
use std::sync::Arc;

const DEPTH_VERTEX: [u8; 32] = [
    0x79, 0x4d, 0x84, 0x82, 0x2e, 0xf5, 0x90, 0xf2, 0x92, 0xa3, 0xaf, 0x49, 0x46, 0x44, 0x28, 0x7f,
    0xaf, 0xa6, 0x3c, 0x25, 0x33, 0xad, 0xcf, 0x31, 0x79, 0xef, 0x7d, 0x6b, 0x64, 0x5f, 0xde, 0xb3,
];
const DEPTH_FRAGMENT: [u8; 32] = [
    0xaa, 0x11, 0xdb, 0xfd, 0x7c, 0x7a, 0x8e, 0x4e, 0xbd, 0xd0, 0x43, 0xec, 0x6c, 0x34, 0xa9, 0x3b,
    0x0e, 0x0f, 0x7e, 0xad, 0xae, 0x27, 0x54, 0x97, 0xe8, 0x1a, 0xf8, 0xfb, 0x35, 0x2a, 0x7f, 0x0e,
];

pub(crate) struct Candidate {
    pub hdr: Surface,
    pub depth: Surface,
    pub bank: PhysicalSlice,
}

pub(super) struct Sample {
    hdr: WeakSurface,
    depth: WeakSurface,
    pub(super) read: WorldDepthRead,
    pub(super) address: u64,
}

impl Candidate {
    pub(crate) fn qualify(draw: &Draw, stages: &[Option<Arc<StagePacket>>; 4]) -> Option<Self> {
        let diag = draw.diagnostics.as_ref()?;
        if diag.sources != [DEPTH_VERTEX, DEPTH_FRAGMENT]
            || draw.viewport.x != 0.0
            || draw.viewport.y != 720.0
            || draw.viewport.width != 1280.0
            || draw.viewport.height != -720.0
        {
            return None;
        }
        let hdr = draw.colors.first()?.as_ref()?;
        let depth = draw.depth.as_ref()?;
        if hdr.info().format != vk::Format::B10G11R11_UFLOAT_PACK32
            || depth.info().format != vk::Format::D32_SFLOAT
            || nvn::scene::whole_2d_extent(hdr).ok()? != [1280, 720]
            || nvn::scene::whole_2d_extent(depth).ok()? != [1280, 720]
        {
            return None;
        }
        let vertex = stages[0].as_ref()?;
        let (address, bytes) = vertex.world_c3;
        if u64::from(bytes) < WORLD_DEPTH_C3_BYTES || address == 0 {
            return None;
        }
        let bank = vertex
            .uses
            .iter()
            .find(|u| {
                !u.write && u.range.address() == address && u.range.size() >= WORLD_DEPTH_C3_BYTES
            })?
            .range
            .slice(0, WORLD_DEPTH_C3_BYTES)
            .ok()?;
        Some(Self {
            hdr: hdr.surface().clone(),
            depth: depth.surface().clone(),
            bank,
        })
    }

    pub(super) fn compile(&self, device: &Device) -> Result<(Program, Sample), nvn::Error> {
        let (program, read) = WorldDepthRead::compile(device, &self.bank)?;
        Ok((
            program,
            Sample {
                hdr: self.hdr.downgrade(),
                depth: self.depth.downgrade(),
                read,
                address: self.bank.address(),
            },
        ))
    }
}

impl Sample {
    pub(super) fn joins(&self, origin: &SceneOrigin) -> bool {
        self.hdr.matches(origin.hdr_surface()) && self.depth.matches(origin.depth_surface())
    }
}

/// The selected VS's final position dot products at PC 0x690–0x780
/// consume these four C3 rows, then AST writes Position.xyzw at 0x790.
pub(super) fn projection(bytes: &[u8]) -> Option<[[f32; 4]; 4]> {
    let fields = bytes.get(0x70..0xb0)?;
    Some(std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            let word = (row * 4 + column) * 4;
            f32::from_le_bytes(fields[word..word + 4].try_into().unwrap())
        })
    }))
}
