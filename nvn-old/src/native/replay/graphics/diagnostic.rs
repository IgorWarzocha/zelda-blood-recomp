//! Failure-only replay context. Never read guest memory or mutate renderer state.
use super::{Error, Executor};
use crate::native::DeviceSession;
use crate::record::Body;

impl Executor {
    pub(super) fn graphics_failure(
        &self,
        runtime: &DeviceSession,
        body: &Body,
        phase: &str,
        stage: Option<usize>,
        error: &Error,
    ) {
        if error.replay_dependency().is_some() || error.native_compilation_pending().is_some() {
            return;
        }
        eprintln!(
            "nvn.draw_failure phase={phase} stage={stage:?} error={error:?} draw={body:?} state={:?} window_origin_upper={} depth_minus_w={} storage_alignment={}",
            self.active.graphics.snapshot,
            self.window_origin_upper,
            self.depth_minus_w,
            self.storage_alignment
        );
        for index in 0..8 {
            if self.active.graphics.snapshot.programs[index].is_none() {
                continue;
            }
            for (kind, ranges) in [
                ("ubo", self.active.ubos[index].as_slice()),
                ("ssbo", self.active.ssbos[index].as_slice()),
            ] {
                for (slot, range) in ranges.iter().enumerate().filter(|(_, r)| r.size != 0) {
                    eprintln!(
                        "nvn.draw_failure stage={index} {kind}[{slot}] address={:#x} size={:#x}",
                        range.address, range.size
                    );
                }
            }
            eprintln!(
                "nvn.draw_failure stage={index} texture_handles={:?} sampler_handles={:?} image_handles={:?}",
                self.active.images.textures[index],
                self.active.images.samplers[index],
                self.active.images.images[index]
            );
        }
        eprintln!(
            "nvn.draw_failure texture_pool={:?} sampler_pool={:?}",
            self.active.images.texture_pool, self.active.images.sampler_pool
        );
        if let Some(targets) = &self.active.graphics.snapshot.targets {
            for attached in targets
                .color
                .iter()
                .take(targets.count as usize)
                .flatten()
                .chain(targets.depth.iter())
            {
                if let Some(texture) = runtime.shared.textures.get(&attached.serial.value()) {
                    eprintln!(
                        "nvn.draw_failure attachment={attached:?} desc={:?} storage={:#x} pool={:#x} swizzle={:?}",
                        texture.desc, texture.storage, texture.pool, texture.swizzle
                    );
                } else {
                    eprintln!("nvn.draw_failure attachment={attached:?} texture=missing");
                }
            }
        }
    }
}
