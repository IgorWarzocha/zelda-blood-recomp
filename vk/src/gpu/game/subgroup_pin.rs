//! Required subgroup size 32 is legal for compute, task, and mesh only when
//! that many lanes cover the workgroup.
//!
//! VUID-VkPipelineShaderStageCreateInfo-pNext-02756: requiredSubgroupSize times
//! maxComputeWorkgroupSubgroups is the most invocations those stages may pin.
//! The spec sets no minimum on the limit. Longshot c4e8e2ea6560.
use ash::vk;

const WORKGROUP: vk::ShaderStageFlags = vk::ShaderStageFlags::from_raw(
    vk::ShaderStageFlags::COMPUTE.as_raw()
        | vk::ShaderStageFlags::TASK_EXT.as_raw()
        | vk::ShaderStageFlags::MESH_EXT.as_raw(),
);

pub(in crate::gpu) fn invocations(local_size: [u32; 3]) -> u64 {
    u64::from(local_size[0])
        .saturating_mul(u64::from(local_size[1]))
        .saturating_mul(u64::from(local_size[2]))
}

pub(in crate::gpu) fn fits(
    pinnable: vk::ShaderStageFlags,
    stage: vk::ShaderStageFlags,
    max_compute_workgroup_subgroups: u32,
    local_size: [u32; 3],
) -> bool {
    if stage.is_empty() || !pinnable.contains(stage) {
        return false;
    }
    if !stage.intersects(WORKGROUP) {
        return true;
    }
    invocations(local_size) <= 32u64.saturating_mul(u64::from(max_compute_workgroup_subgroups))
}

/// `words` is the SPIR-V that will be pinned. Workgroup stages without a
/// literal LocalSize stay unpinned.
pub(in crate::gpu) fn accepts_required_size(
    stage: vk::ShaderStageFlags,
    words: &[u32],
    max_compute_workgroup_subgroups: u32,
) -> bool {
    if !stage.intersects(WORKGROUP) {
        return true;
    }
    accepts_local_size(stage, local_size(words), max_compute_workgroup_subgroups)
}

pub(super) fn accepts_local_size(
    stage: vk::ShaderStageFlags,
    local_size: Option<[u32; 3]>,
    max_compute_workgroup_subgroups: u32,
) -> bool {
    !stage.intersects(WORKGROUP)
        || local_size.is_some_and(|size| {
            invocations(size) <= 32u64.saturating_mul(u64::from(max_compute_workgroup_subgroups))
        })
}

fn local_size(words: &[u32]) -> Option<[u32; 3]> {
    if words.first() != Some(&0x0723_0203) {
        return None;
    }
    let mut index = 5;
    while index < words.len() {
        let count = (words[index] >> 16) as usize;
        let opcode = words[index] & 0xffff;
        if count == 0 || index + count > words.len() {
            return None;
        }
        // OpExecutionMode LocalSize
        if opcode == 16 && count >= 6 && words[index + 2] == 17 {
            return Some([words[index + 3], words[index + 4], words[index + 5]]);
        }
        index += count;
    }
    None
}

impl super::native::NativeCapabilities {
    pub fn subgroup_size_for(&self, stage: vk::ShaderStageFlags, local_size: [u32; 3]) -> u32 {
        if fits(
            self.subgroup32_stages,
            stage,
            self.max_compute_workgroup_subgroups,
            local_size,
        ) {
            32
        } else {
            self.subgroup_size
        }
    }
}
