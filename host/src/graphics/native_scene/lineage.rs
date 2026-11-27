//! Arm before the original composite's issue cut so even its first writer
//! is observed. Successor nominations remain attached to their own markers.
use super::{Dispatch, Marker, Phase, State};
use crate::graphics::{guest_memory::Resources, guest_shaders::StagePacket};
use nvn::{DescriptorValue, Device};
use shader::native::ScenePostprocessStage as Stage;
use std::path::PathBuf;

pub(super) fn trigger() -> Option<PathBuf> {
    std::env::var_os("ZELDA_NVN_SCENE_LINEAGE_TRIGGER").map(PathBuf::from)
}

impl Marker {
    pub(crate) fn nominate_lineage(
        &self,
        state: &mut State,
        device: &mut Device,
        resources: &mut Resources,
    ) {
        let Some(branch) = &state.branch else { return };
        if let Self::Composite { .. } = self
            && matches!(&branch.phase, Phase::Composite)
            && let Some(path) = &state.lineage_trigger
        {
            match std::fs::remove_file(path) {
                Ok(()) => {
                    state.lineage_trigger = None;
                    resources.set_postprocess_lineage(Some(
                        device.begin_postprocess_lineage(state.epoch),
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    eprintln!("nvn.scene_lineage trigger unavailable: {e}");
                    state.lineage_trigger = None;
                }
            }
        }
        let Some(trace) = device.postprocess_lineage() else {
            return;
        };
        let image = |name, image: &nvn::Surface| {
            trace.watch(
                name,
                Some(image),
                resources.postprocess_image_backings(image),
            );
        };
        match self {
            Self::Composite { draw, .. } if matches!(&branch.phase, Phase::Composite) => {
                image("guest_world_hdr", branch.frame.original_hdr());
                if let [Some(output)] = &*draw.colors {
                    image("guest_composite", output.surface());
                }
            }
            Self::Compute {
                stage,
                packet,
                dispatch,
                ..
            } if matches!(&branch.phase, Phase::Compute(expected) if stage == expected) => {
                if let Some(output) = writer(packet) {
                    image(original_product(*stage), output.surface());
                }
                if *stage == Stage::TileClassify {
                    for (name, address, bytes) in compaction(packet).unwrap_or_default() {
                        trace.watch(
                            name,
                            None,
                            resources.postprocess_raw_backings(address, bytes),
                        );
                    }
                }
                if let Dispatch::Indirect(args) = dispatch {
                    let spans = args
                        .diagnostic_guest_address()
                        .map_or_else(Vec::new, |address| {
                            resources.postprocess_raw_backings(address, args.size())
                        });
                    trace.watch("guest_resolve_indirect", None, spans);
                }
            }
            _ => {}
        }
    }
}

pub(super) fn writer(packet: &StagePacket) -> Option<&nvn::TextureView> {
    packet
        .descriptors()
        .iter()
        .find_map(|item| match &item.value {
            DescriptorValue::Texture(view) if item.write => Some(view),
            _ => None,
        })
}

pub(super) fn companion_product(stage: Stage) -> &'static str {
    match stage {
        Stage::Composite => "companion_composite",
        Stage::TileClassify => "companion_classify",
        Stage::TileResolve => "companion_resolve",
        Stage::Pack => "companion_pack",
        Stage::Neural => "neural_canvas",
    }
}

fn original_product(stage: Stage) -> &'static str {
    match stage {
        Stage::Composite => "guest_composite",
        Stage::TileClassify => "guest_classify",
        Stage::TileResolve => "guest_resolve",
        Stage::Pack => "guest_pack",
        Stage::Neural => "neural_canvas",
    }
}

fn compaction(packet: &StagePacket) -> Option<[(&'static str, u64, u64); 2]> {
    let driver = packet.scene_driver().ok()?;
    let pointer = |at: usize| Some(u64::from_le_bytes(driver.get(at..at + 8)?.try_into().ok()?));
    let capacity = u32::from_le_bytes(driver.get(0x78..0x7c)?.try_into().ok()?);
    Some([
        ("guest_tile_list", pointer(0x110)?, u64::from(capacity) * 4),
        ("guest_tile_counter", pointer(0x120)?, 8),
    ])
}
