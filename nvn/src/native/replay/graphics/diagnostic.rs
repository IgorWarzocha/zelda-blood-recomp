//! Failure-only replay context. Never read guest memory or mutate renderer state.
use super::{Error, Executor, Runtime};
use crate::record::Body;

impl Executor {
    pub(super) fn graphics_failure(
        &self,
        runtime: &Runtime,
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
            self.graphics.snapshot,
            self.window_origin_upper,
            self.depth_minus_w,
            self.storage_alignment
        );
        for index in 0..8 {
            if self.graphics.snapshot.programs[index].is_none() {
                continue;
            }
            for (kind, ranges) in [
                ("ubo", self.ubos[index].as_slice()),
                ("ssbo", self.ssbos[index].as_slice()),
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
                self.images.textures[index], self.images.samplers[index], self.images.images[index]
            );
        }
        eprintln!(
            "nvn.draw_failure texture_pool={:?} sampler_pool={:?}",
            self.images.texture_pool, self.images.sampler_pool
        );
        if let Some(targets) = &self.graphics.snapshot.targets {
            for attached in targets
                .color
                .iter()
                .take(targets.count as usize)
                .flatten()
                .chain(targets.depth.iter())
            {
                if let Some(texture) = runtime.textures.get(&attached.serial.value()) {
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
