//! A driver compiler failure is built once more without its optimizer.
//! Memory exhaustion and an intentional cache miss are not compiler failures.
//! `VkPipelineCreateFlags2` replaces `info.flags`, so a chain that carries it
//! is retried by the caller that owns the structure.

use std::{
    ffi::c_void,
    sync::atomic::{AtomicU32, Ordering},
};

use ash::vk;

const DISABLE: vk::PipelineCreateFlags = vk::PipelineCreateFlags::DISABLE_OPTIMIZATION;
const FAIL_ON: vk::PipelineCreateFlags = vk::PipelineCreateFlags::FAIL_ON_PIPELINE_COMPILE_REQUIRED;

pub(super) trait CreateFlags {
    fn flags(&self) -> vk::PipelineCreateFlags;
    fn p_next(&self) -> *const c_void;
    fn set_unoptimized(&mut self);
}

impl CreateFlags for vk::GraphicsPipelineCreateInfo<'_> {
    fn flags(&self) -> vk::PipelineCreateFlags {
        self.flags
    }
    fn p_next(&self) -> *const c_void {
        self.p_next
    }
    fn set_unoptimized(&mut self) {
        self.flags |= DISABLE;
    }
}

impl CreateFlags for vk::ComputePipelineCreateInfo<'_> {
    fn flags(&self) -> vk::PipelineCreateFlags {
        self.flags
    }
    fn p_next(&self) -> *const c_void {
        self.p_next
    }
    fn set_unoptimized(&mut self) {
        self.flags |= DISABLE;
    }
}

pub(super) fn retry_batch<T: CreateFlags>(
    device: &ash::Device,
    kind: &str,
    infos: &mut [T],
    result: Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)>,
    mut create: impl FnMut(&[T]) -> Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)>,
) -> Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)> {
    let retry = match &result {
        Err((pipelines, error))
            if infos
                .iter()
                .all(|info| unsafe { cache_can_retry(*error, info.flags(), info.p_next()) }) =>
        {
            Some((*error, pipelines.clone()))
        }
        _ => None,
    };
    let Some((error, pipelines)) = retry else {
        return result;
    };
    destroy(device, &pipelines);
    for info in &mut *infos {
        info.set_unoptimized();
    }
    let second = create(infos);
    note(kind, error, second_result(&second));
    second
}

/// Caller-owned flags2 is active, so the cache left this failure untouched.
pub(in crate::gpu) fn allow(
    result: vk::Result,
    flags: vk::PipelineCreateFlags,
    flags2: vk::PipelineCreateFlags2KHR,
) -> bool {
    compiler_failure(result) && !blocked(u64::from(flags.as_raw()) | flags2.as_raw())
}

/// `flags2` replaces `info.flags` and the create info borrows that struct, so
/// the bit is written through the pointer already linked into `p_next`.
pub(in crate::gpu) fn mark_unoptimized(flags: &mut vk::PipelineCreateFlags, p_next: *const c_void) {
    *flags |= DISABLE;
    unsafe { disable_in_chain(p_next) };
}

pub(in crate::gpu) fn destroy(device: &ash::Device, pipelines: &[vk::Pipeline]) {
    for pipeline in pipelines {
        if *pipeline != vk::Pipeline::null() {
            unsafe { device.destroy_pipeline(*pipeline, None) };
        }
    }
}

pub(in crate::gpu) fn note(kind: &str, first: vk::Result, second: vk::Result) {
    static TOLD: AtomicU32 = AtomicU32::new(0);
    if TOLD.fetch_add(1, Ordering::Relaxed) >= 20 {
        return;
    }
    eprintln!("vk.pipeline_unoptimized kind={kind} first={first:?} second={second:?}");
}

fn compiler_failure(result: vk::Result) -> bool {
    !matches!(
        result,
        vk::Result::SUCCESS
            | vk::Result::ERROR_OUT_OF_HOST_MEMORY
            | vk::Result::ERROR_OUT_OF_DEVICE_MEMORY
            | vk::Result::PIPELINE_COMPILE_REQUIRED
    )
}

fn blocked(bits: u64) -> bool {
    let disable = u64::from(DISABLE.as_raw());
    let fail_on = u64::from(FAIL_ON.as_raw());
    bits & (disable | fail_on) != 0
}

/// The cache can set `info.flags` only. A flags2 struct in the chain replaces
/// that field, and the caller still owns it.
unsafe fn cache_can_retry(
    result: vk::Result,
    flags: vk::PipelineCreateFlags,
    p_next: *const c_void,
) -> bool {
    compiler_failure(result)
        && !blocked(u64::from(flags.as_raw()))
        && !unsafe { chain_has_flags2(p_next) }
}

unsafe fn chain_has_flags2(p_next: *const c_void) -> bool {
    unsafe { walk_flags2(p_next, false) }
}

unsafe fn disable_in_chain(p_next: *const c_void) {
    unsafe { walk_flags2(p_next, true) };
}

unsafe fn walk_flags2(p_next: *const c_void, disable: bool) -> bool {
    let marker = vk::PipelineCreateFlags2CreateInfoKHR::default().s_type;
    let mut cursor = p_next.cast::<vk::BaseInStructure<'_>>();
    while !cursor.is_null() {
        let (s_type, next) = unsafe {
            let header = &*cursor;
            (header.s_type, header.p_next)
        };
        if s_type == marker {
            if disable {
                let flags2 = cursor.cast::<vk::PipelineCreateFlags2CreateInfoKHR<'_>>();
                unsafe {
                    (*flags2.cast_mut()).flags |= vk::PipelineCreateFlags2KHR::DISABLE_OPTIMIZATION;
                }
            }
            return true;
        }
        cursor = next;
    }
    false
}

fn second_result(
    result: &Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)>,
) -> vk::Result {
    match result {
        Ok(_) => vk::Result::SUCCESS,
        Err((_, result)) => *result,
    }
}
