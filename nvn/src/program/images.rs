//! Exact per-image producer/consumer stage and access tracking.
//! Replaces coarse `ALL_COMMANDS + MEMORY_WRITE|READ` barriers with exact
//! `LastWrite { stages, access }` transitions and batched `vkCmdPipelineBarrier2`.
use crate::{
    Surface,
    execute::ImageUse,
    surface::Transfer,
    texture::{IMAGE_WRITE_ACCESS, image_all_stages, shader_stages},
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use platform::fast_hash::FastHashMap;
use std::{
    cell::RefCell,
    collections::hash_map::Entry,
    ops::{Deref, DerefMut},
};

#[derive(Clone, Copy)]
pub(crate) struct LastWrite {
    pub(crate) stages: P,
    pub(crate) access: A,
}

#[derive(Clone, Copy)]
struct ImageState {
    /// Exact producer of the latest write in this stream, or `None` if last
    /// written before this stream started.
    last_write: Option<LastWrite>,
    /// Reader stages since `last_write` (needed for exact WAR execution order).
    readers: P,
    /// Consumer stages to which `last_write` (or prior external write) is visible.
    visible_to: P,
    /// True once written inside this stream (tracks `written()` for rate reopen).
    written_in_stream: bool,
    /// `Images::sampled_epoch` when `last_write` was recorded (for direct-heap WAR).
    write_epoch: u64,
}

#[derive(Default)]
pub(super) struct Images {
    state: FastHashMap<vk::Image, ImageState>,
    // A later read changes visibility, never the earlier release obligation.
    writes: FastHashMap<vk::Image, Surface>,
    seeds: FastHashMap<vk::Image, Surface>,
    /// Sampleable/storage images written in this stream not yet released to shaders.
    unreleased_sampled_writes: smallvec::SmallVec<[vk::Image; 8]>,
    sampled_epoch: u64,
    sampled_readers: P,
}

thread_local! {
    static TLS_IMAGES: RefCell<Option<Images>> = const { RefCell::new(None) };
}

pub(super) struct ScratchImages(Option<Images>);

impl Deref for ScratchImages {
    type Target = Images;
    #[inline]
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().unwrap()
    }
}

impl DerefMut for ScratchImages {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().unwrap()
    }
}

impl Drop for ScratchImages {
    fn drop(&mut self) {
        if let Some(mut images) = self.0.take() {
            images.state.clear();
            images.writes.clear();
            images.seeds.clear();
            images.unreleased_sampled_writes.clear();
            images.sampled_epoch = 0;
            images.sampled_readers = P::empty();
            let _ = TLS_IMAGES.try_with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut()
                    && slot.is_none()
                {
                    *slot = Some(images);
                }
            });
        }
    }
}

impl ScratchImages {
    pub(super) fn finish_vecs(mut self) -> (Vec<Surface>, Vec<Surface>) {
        let images = self.0.as_mut().unwrap();
        let writes: Vec<Surface> = images.writes.drain().map(|(_, s)| s).collect();
        let seeds: Vec<Surface> = images.seeds.drain().map(|(_, s)| s).collect();
        (writes, seeds)
    }
}

impl Images {
    pub(super) fn scratch() -> ScratchImages {
        let existing = TLS_IMAGES
            .try_with(|cell| cell.try_borrow_mut().ok().and_then(|mut slot| slot.take()))
            .ok()
            .flatten();
        ScratchImages(Some(existing.unwrap_or_default()))
    }
    pub(super) fn written(&self, image: vk::Image) -> bool {
        self.state
            .get(&image)
            .is_some_and(|s| s.written_in_stream && s.visible_to.is_empty())
    }

    pub(super) fn record_inline_attachment_write(
        &mut self,
        surface: &Surface,
        stages: P,
        access: A,
    ) {
        self.seed(surface);
        self.publish(surface);
        self.note_sampled_write(surface);
        let write_access = write_access_only(access);
        let epoch = self.sampled_epoch;
        match self.state.entry(surface.0.handle) {
            Entry::Occupied(mut slot) => {
                let s = slot.get_mut();
                let lw = s.last_write.get_or_insert(LastWrite {
                    stages: P::empty(),
                    access: A::empty(),
                });
                lw.stages |= stages;
                lw.access |= write_access;
                s.readers = P::empty();
                s.visible_to = P::empty();
                s.written_in_stream = true;
                s.write_epoch = epoch;
            }
            Entry::Vacant(slot) => {
                slot.insert(ImageState {
                    last_write: Some(LastWrite {
                        stages,
                        access: write_access,
                    }),
                    readers: P::empty(),
                    visible_to: P::empty(),
                    written_in_stream: true,
                    write_epoch: epoch,
                });
            }
        }
    }

    fn note_sampled_write(&mut self, surface: &Surface) {
        if surface
            .0
            .info
            .usage
            .intersects(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::STORAGE)
            && !self.unreleased_sampled_writes.contains(&surface.0.handle)
        {
            self.unreleased_sampled_writes.push(surface.0.handle);
        }
    }

    /// Release any sampleable/storage images written earlier in this stream to
    /// shader stages before a new render pass or compute launch reads from the
    /// global direct descriptor heap. Skips images written directly by `next_writes`
    /// (which `Images::launch` synchronizes itself).
    pub(super) fn publish_for_sampled_reads(
        &mut self,
        cmd: vk::CommandBuffer,
        next_writes: &[ImageUse],
    ) {
        if self.unreleased_sampled_writes.is_empty() {
            return;
        }
        let mut barriers: smallvec::SmallVec<[vk::ImageMemoryBarrier2<'static>; 4]> =
            smallvec::SmallVec::new();
        let mut barrier_ctx: Option<&crate::context::Context> = None;
        let mut retained: smallvec::SmallVec<[vk::Image; 4]> = smallvec::SmallVec::new();
        for handle in self.unreleased_sampled_writes.drain(..) {
            if next_writes
                .iter()
                .any(|u| u.writes() && u.surface.0.handle == handle)
            {
                retained.push(handle);
                continue;
            }
            let (Some(surface), Some(state)) =
                (self.writes.get(&handle), self.state.get_mut(&handle))
            else {
                continue;
            };
            let shaders = shader_stages(&surface.0.ctx.caps);
            if state.visible_to.contains(shaders) {
                continue;
            }
            if let Some(lw) = state.last_write
                && !lw.stages.is_empty()
            {
                barrier_ctx = Some(&surface.0.ctx);
                barriers.push(surface.0.shader_read_release_exact(lw.stages, lw.access));
                state.visible_to |= shaders;
            }
        }
        self.unreleased_sampled_writes.extend(retained);
        if let Some(ctx) = barrier_ctx
            && !barriers.is_empty()
        {
            unsafe {
                ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().image_memory_barriers(&barriers),
                );
            }
        }
    }

    #[inline]
    pub(super) fn note_sampled_read(&mut self, stages: P) {
        self.sampled_readers |= stages;
        self.sampled_epoch += 1;
    }

    pub(super) fn reader_ready(&self, use_: &ImageUse) -> bool {
        match self.state.get(&use_.surface.0.handle) {
            None => use_.shader_read,
            Some(state) => state.visible_to.contains(use_.stages),
        }
    }

    // Returns published shader reads, scoped acquires, and attachment acquires removed.
    pub(super) fn launch<'a>(
        &mut self,
        cmd: vk::CommandBuffer,
        uses: impl IntoIterator<Item = &'a ImageUse>,
        continue_rendering: bool,
    ) -> [u64; 3] {
        let mut work = [0; 3];
        let mut barriers: smallvec::SmallVec<[vk::ImageMemoryBarrier2<'static>; 4]> =
            smallvec::SmallVec::new();
        let mut barrier_ctx: Option<&crate::context::Context> = None;
        let epoch = self.sampled_epoch;
        let global_readers = self.sampled_readers;
        for use_ in uses {
            let image = &use_.surface.0;
            let write = use_.writes();
            // Publication belongs to this original admission, including the
            // shader-reader fast path that intentionally preserves absence.
            self.seed(&use_.surface);
            if continue_rendering && use_.attachment_only {
                // Attachment accesses are raster ordered inside one instance.
                work[2] += 1;
                let mut need_publish = false;
                match self.state.entry(image.handle) {
                    Entry::Occupied(mut slot) => {
                        let s = slot.get_mut();
                        if write {
                            if !s.written_in_stream {
                                need_publish = true;
                            }
                            let lw = s.last_write.get_or_insert(LastWrite {
                                stages: P::empty(),
                                access: A::empty(),
                            });
                            lw.stages |= use_.stages;
                            lw.access |= write_access_only(use_.access);
                            s.readers = P::empty();
                            s.visible_to = P::empty();
                            s.written_in_stream = true;
                            s.write_epoch = epoch;
                        } else {
                            s.readers |= use_.stages;
                        }
                    }
                    Entry::Vacant(slot) => {
                        if write {
                            need_publish = true;
                        }
                        slot.insert(if write {
                            ImageState {
                                last_write: Some(LastWrite {
                                    stages: use_.stages,
                                    access: write_access_only(use_.access),
                                }),
                                readers: P::empty(),
                                visible_to: P::empty(),
                                written_in_stream: true,
                                write_epoch: epoch,
                            }
                        } else {
                            ImageState {
                                last_write: None,
                                readers: use_.stages,
                                visible_to: use_.stages,
                                written_in_stream: false,
                                write_epoch: 0,
                            }
                        });
                    }
                }
                if need_publish {
                    self.publish(&use_.surface);
                }
                if write {
                    self.note_sampled_write(&use_.surface);
                }
                continue;
            }
            let ext_stages = image_all_stages(&image.ctx.caps);
            let shaders = shader_stages(&image.ctx.caps);
            let mut need_publish = false;
            match self.state.entry(image.handle) {
                Entry::Vacant(slot) if !write && use_.shader_read => {
                    work[0] += 1;
                    // Prior batch tail already released written images to shader stages.
                    slot.insert(ImageState {
                        last_write: None,
                        readers: use_.stages,
                        visible_to: shaders,
                        written_in_stream: false,
                        write_epoch: 0,
                    });
                }
                Entry::Vacant(slot) => {
                    if write {
                        work[1] += 1;
                        need_publish = true;
                    }
                    barrier_ctx = Some(&image.ctx);
                    barriers.push(image.barrier_exact_info(
                        false,
                        ext_stages,
                        IMAGE_WRITE_ACCESS,
                        use_.stages,
                        use_.access,
                        image.full_range(),
                    ));
                    slot.insert(if write {
                        ImageState {
                            last_write: Some(LastWrite {
                                stages: use_.stages,
                                access: write_access_only(use_.access),
                            }),
                            readers: P::empty(),
                            visible_to: P::empty(),
                            written_in_stream: true,
                            write_epoch: epoch,
                        }
                    } else {
                        ImageState {
                            last_write: None,
                            readers: use_.stages,
                            visible_to: use_.stages,
                            written_in_stream: false,
                            write_epoch: 0,
                        }
                    });
                }
                Entry::Occupied(mut slot) => {
                    let s = slot.get_mut();
                    if !write {
                        if s.visible_to.contains(use_.stages) {
                            s.readers |= use_.stages;
                        } else {
                            let (src_stages, src_access) = match s.last_write {
                                Some(lw) => (lw.stages, lw.access),
                                None => (ext_stages, IMAGE_WRITE_ACCESS),
                            };
                            if !src_stages.is_empty() {
                                barrier_ctx = Some(&image.ctx);
                                barriers.push(image.barrier_exact_info(
                                    false,
                                    src_stages,
                                    src_access,
                                    use_.stages,
                                    use_.access,
                                    image.full_range(),
                                ));
                            }
                            s.visible_to |= use_.stages;
                            s.readers |= use_.stages;
                        }
                    } else {
                        work[1] += 1;
                        if !s.written_in_stream {
                            need_publish = true;
                        }
                        let (mut src_stages, src_access) = match s.last_write {
                            Some(lw) => (lw.stages, lw.access),
                            // Prior write occurred before this stream; include
                            // external image writers so RMW/WAW stays ordered.
                            None => (ext_stages, IMAGE_WRITE_ACCESS),
                        };
                        // WAR only needs execution dependency on prior reader stages.
                        src_stages |= s.readers;
                        if epoch > s.write_epoch
                            && image.info.usage.intersects(
                                vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::STORAGE,
                            )
                        {
                            src_stages |= global_readers;
                        }
                        if !src_stages.is_empty() {
                            barrier_ctx = Some(&image.ctx);
                            barriers.push(image.barrier_exact_info(
                                false,
                                src_stages,
                                src_access,
                                use_.stages,
                                use_.access,
                                image.full_range(),
                            ));
                        }
                        s.last_write = Some(LastWrite {
                            stages: use_.stages,
                            access: write_access_only(use_.access),
                        });
                        s.readers = P::empty();
                        s.visible_to = P::empty();
                        s.written_in_stream = true;
                        s.write_epoch = epoch;
                    }
                }
            }
            if need_publish {
                self.publish(&use_.surface);
            }
            if write {
                self.note_sampled_write(&use_.surface);
            }
        }
        if let Some(ctx) = barrier_ctx
            && !barriers.is_empty()
        {
            unsafe {
                ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().image_memory_barriers(&barriers),
                );
            }
        }
        work
    }

    /// Emit exact write acquire for standalone clear/mask helpers using tracked
    /// `LastWrite` + prior readers instead of `ALL_COMMANDS`.
    pub(super) fn acquire_write(
        &mut self,
        cmd: vk::CommandBuffer,
        surface: &Surface,
        dst_stages: P,
        dst_access: A,
    ) {
        self.seed(surface);
        self.publish(surface);
        self.note_sampled_write(surface);
        let image = &surface.0;
        let ext_stages = image_all_stages(&image.ctx.caps);
        let epoch = self.sampled_epoch;
        let global_readers = self.sampled_readers;
        let (src_stages, src_access) = match self.state.get(&image.handle) {
            None => (ext_stages, IMAGE_WRITE_ACCESS),
            Some(s) => {
                let (mut st, ac) = match s.last_write {
                    Some(lw) => (lw.stages, lw.access),
                    None => (ext_stages, IMAGE_WRITE_ACCESS),
                };
                st |= s.readers;
                if epoch > s.write_epoch
                    && image
                        .info
                        .usage
                        .intersects(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::STORAGE)
                {
                    st |= global_readers;
                }
                (st, ac)
            }
        };
        if !src_stages.is_empty() {
            image.barrier_exact(cmd, false, src_stages, src_access, dst_stages, dst_access);
        }
        self.state.insert(
            image.handle,
            ImageState {
                last_write: Some(LastWrite {
                    stages: dst_stages,
                    access: write_access_only(dst_access),
                }),
                readers: P::empty(),
                visible_to: P::empty(),
                written_in_stream: true,
                write_epoch: epoch,
            },
        );
    }

    pub(super) fn seed(&mut self, surface: &Surface) {
        if surface.pending_seed().is_some() {
            self.seeds
                .entry(surface.0.handle)
                .or_insert_with(|| surface.clone());
        }
    }

    fn publish(&mut self, surface: &Surface) {
        self.writes
            .entry(surface.0.handle)
            .or_insert_with(|| surface.clone());
    }

    pub(super) fn initialize(&mut self, surface: &Surface) {
        // Explicit initializers and retained publications own their seed cuts.
        self.publish(surface);
        self.note_sampled_write(surface);
        let ext_stages = image_all_stages(&surface.0.ctx.caps);
        let epoch = self.sampled_epoch;
        self.state.insert(
            surface.0.handle,
            ImageState {
                last_write: Some(LastWrite {
                    stages: ext_stages,
                    access: IMAGE_WRITE_ACCESS,
                }),
                readers: P::empty(),
                visible_to: P::empty(),
                written_in_stream: true,
                write_epoch: epoch,
            },
        );
    }

    pub(super) fn initialize_undefined(&mut self, surface: &Surface) {
        self.publish(surface);
        let all = image_all_stages(&surface.0.ctx.caps);
        let epoch = self.sampled_epoch;
        self.state.insert(
            surface.0.handle,
            ImageState {
                last_write: Some(LastWrite {
                    stages: P::NONE,
                    access: A::NONE,
                }),
                readers: P::empty(),
                visible_to: all,
                written_in_stream: false,
                write_epoch: epoch,
            },
        );
    }

    pub(super) fn write_with(&mut self, surface: &Surface, stages: P, access: A) {
        self.seed(surface);
        self.publish(surface);
        self.note_sampled_write(surface);
        let epoch = self.sampled_epoch;
        self.state.insert(
            surface.0.handle,
            ImageState {
                last_write: Some(LastWrite {
                    stages,
                    access: write_access_only(access),
                }),
                readers: P::empty(),
                visible_to: P::empty(),
                written_in_stream: true,
                write_epoch: epoch,
            },
        );
    }

    pub(super) fn write(&mut self, surface: &Surface) {
        let ext_stages = image_all_stages(&surface.0.ctx.caps);
        self.write_with(surface, ext_stages, IMAGE_WRITE_ACCESS);
    }

    pub(super) fn copy_read(&mut self, surface: &Surface) {
        self.read_with(surface, P::COPY);
    }

    pub(super) fn other_read(&mut self, surface: &Surface) {
        let stages = image_all_stages(&surface.0.ctx.caps);
        self.read_with(surface, stages);
    }

    pub(super) fn read_with(&mut self, surface: &Surface, stages: P) {
        self.seed(surface);
        let image = surface.0.handle;
        match self.state.entry(image) {
            Entry::Occupied(mut slot) => {
                let s = slot.get_mut();
                s.readers |= stages;
                s.visible_to |= stages;
            }
            Entry::Vacant(slot) => {
                slot.insert(ImageState {
                    last_write: None,
                    readers: stages,
                    visible_to: stages,
                    written_in_stream: false,
                    write_epoch: 0,
                });
            }
        }
    }

    pub(super) fn copied(&self, image: vk::Image) -> Option<Transfer> {
        self.state
            .get(&image)
            .is_some_and(|s| s.visible_to.contains(P::COPY))
            .then_some(Transfer::Read)
    }

    /// Emit exact `shader_read_release_exact` barriers ONLY for sampleable/storage
    /// images written in this stream whose latest write is not already visible to
    /// shader stages.
    pub(super) fn tail_releases(
        &self,
    ) -> smallvec::SmallVec<[vk::ImageMemoryBarrier2<'static>; 4]> {
        let mut barriers = smallvec::SmallVec::new();
        for (handle, surface) in &self.writes {
            if !surface
                .0
                .info
                .usage
                .intersects(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::STORAGE)
            {
                continue;
            }
            let Some(state) = self.state.get(handle) else {
                continue;
            };
            let shaders = shader_stages(&surface.0.ctx.caps);
            if state.visible_to.contains(shaders) {
                continue;
            }
            if let Some(lw) = state.last_write
                && !lw.stages.is_empty()
            {
                barriers.push(surface.0.shader_read_release_exact(lw.stages, lw.access));
            }
        }
        barriers
    }

    pub(super) fn finish(self) -> (impl Iterator<Item = Surface>, impl Iterator<Item = Surface>) {
        (self.writes.into_values(), self.seeds.into_values())
    }
}

#[inline]
fn write_access_only(access: A) -> A {
    access & IMAGE_WRITE_ACCESS
}
