//! Graphics-side first use of privately initialized images.
use crate::{Surface, surface::PendingSeed, texture::initial::Initial, tiling::seed};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::atomic::Ordering;

pub(crate) enum AcquiredSeed {
    Initial(Initial, Surface),
    Transfer {
        wait_value: u64,
        image_barrier: vk::ImageMemoryBarrier2<'static>,
        encoded_barrier: Option<vk::BufferMemoryBarrier2<'static>>,
        surface: Surface,
    },
}

/// Inspect a surface's pending seed (either inline `Initial` or async compute
/// `Transfer`) and mark it claimed if acquired. Caller records barriers/cmds on
/// the active primary CB and retains returned `Initial` / `Surface` until fence
/// completion.
pub(crate) fn claim_seed(
    surface: &Surface,
    producer_family: u32,
) -> Option<AcquiredSeed> {
    let seed = surface.pending_seed()?;
    match seed {
        PendingSeed::Initial => {
            // Mark seed claimed only if we won the take race.
            let initial = surface.take_initial()?;
            surface.0.seed.store(u64::MAX, Ordering::Release);
            Some(AcquiredSeed::Initial(initial, surface.clone()))
        }
        PendingSeed::Transfer(value) => {
            if surface
                .0
                .seed
                .compare_exchange(value, u64::MAX, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return None;
            }
            let image_barrier = seed::handoff(surface, producer_family)
                .dst_stage_mask(P::ALL_COMMANDS)
                .dst_access_mask(A::MEMORY_READ | A::MEMORY_WRITE);
            let encoded_barrier = surface.0.encoded.get().map(|plane| {
                seed::encoded_handoff(surface, plane, producer_family)
                    .dst_stage_mask(P::ALL_COMMANDS)
                    .dst_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)
            });
            Some(AcquiredSeed::Transfer {
                wait_value: value,
                image_barrier,
                encoded_barrier,
                surface: surface.clone(),
            })
        }
    }
}
