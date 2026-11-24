//! Entry-point model and hardware contracts observed during module admission.
//! Graphics reports the entry result first. Compute reports the hardware result
//! first. The diagnostic is printed only for the result the caller returns.
use super::NativePipelineOptions;
use super::fma;
use crate::Error;
use ash::vk;

#[derive(Clone, Copy)]
struct Fault {
    error: Error,
    report: Option<&'static str>,
}

impl Fault {
    fn shader() -> Self {
        Self {
            error: Error::Shader,
            report: None,
        }
    }

    fn unsupported(report: &'static str) -> Self {
        Self {
            error: Error::Unsupported,
            report: Some(report),
        }
    }

    fn report(self) -> Error {
        if let Some(report) = self.report {
            eprintln!("{report}");
        }
        self.error
    }
}

pub(in crate::gpu::game) struct ShaderGate {
    pub(in crate::gpu::game) entry: Result<(), Error>,
    hardware: Result<(), Fault>,
}

impl ShaderGate {
    pub(in crate::gpu::game) fn entry_first(&self) -> Result<(), Error> {
        self.entry?;
        self.hardware.map_err(Fault::report)
    }

    pub(in crate::gpu::game) fn hardware(&self) -> Result<(), Error> {
        self.hardware.map_err(Fault::report)
    }
}

pub(in crate::gpu::game) struct ShaderAdmission<'a> {
    stage: vk::ShaderStageFlags,
    options: &'a NativePipelineOptions,
    logical: &'a crate::gpu::logical::Logical,
    entry: Result<u32, Error>,
    hardware: Result<(), Fault>,
    fma_types: fma::Types,
    found: bool,
}

impl<'a> ShaderAdmission<'a> {
    pub(in crate::gpu::game) fn new(
        header_valid: bool,
        stage: vk::ShaderStageFlags,
        options: &'a NativePipelineOptions,
        logical: &'a crate::gpu::logical::Logical,
    ) -> Self {
        Self {
            stage,
            options,
            logical,
            entry: execution_model(stage)
                .ok_or(Error::Unsupported)
                .and_then(|model| {
                    if header_valid {
                        Ok(model)
                    } else {
                        Err(Error::Shader)
                    }
                }),
            hardware: Ok(()),
            fma_types: fma::Types::default(),
            found: false,
        }
    }

    pub(in crate::gpu::game) fn observe(&mut self, opcode: u32, inst: &[u32]) {
        if let Ok(model) = self.entry
            && opcode == 15
            && inst.len() >= 5
            && inst[3] == 0x6e69_616d
            && inst[4] == 0
        {
            if inst[1] == model {
                self.found = true;
            } else {
                self.entry = Err(Error::Shader);
            }
        }
        if self.hardware.is_ok() {
            self.hardware = hardware_instruction(
                inst,
                &mut self.fma_types,
                self.stage,
                self.options,
                self.logical,
            );
        }
    }

    pub(in crate::gpu::game) fn finish(self, intact: bool) -> ShaderGate {
        ShaderGate {
            entry: self.entry.and_then(|_| {
                if self.found && intact {
                    Ok(())
                } else {
                    Err(Error::Shader)
                }
            }),
            hardware: self
                .hardware
                .and_then(|_| if intact { Ok(()) } else { Err(Fault::shader()) }),
        }
    }
}

fn execution_model(stage: vk::ShaderStageFlags) -> Option<u32> {
    Some(match stage {
        vk::ShaderStageFlags::VERTEX => 0,
        vk::ShaderStageFlags::TESSELLATION_CONTROL => 1,
        vk::ShaderStageFlags::TESSELLATION_EVALUATION => 2,
        vk::ShaderStageFlags::GEOMETRY => 3,
        vk::ShaderStageFlags::FRAGMENT => 4,
        vk::ShaderStageFlags::COMPUTE => 5,
        vk::ShaderStageFlags::TASK_EXT => 5364,
        vk::ShaderStageFlags::MESH_EXT => 5365,
        _ => return None,
    })
}

fn hardware_instruction(
    inst: &[u32],
    fma_types: &mut fma::Types,
    stage: vk::ShaderStageFlags,
    options: &NativePipelineOptions,
    logical: &crate::gpu::logical::Logical,
) -> Result<(), Fault> {
    match fma_types.validate(inst, logical.shader_fma_float16, logical.shader_fma_float32) {
        Ok(()) => {}
        Err(Error::Unsupported) => {
            return Err(Fault::unsupported(
                "vk.native_shader: exact FMA requires enabled width-specific VK_KHR_shader_fma features",
            ));
        }
        Err(_) => return Err(Fault::shader()),
    }
    let opcode = inst[0] & 0xffff;
    if opcode == 16
        && inst.len() == 4
        && inst[3] == 16
        && matches!(inst[2], 4459 | 4462)
        && !logical.preserved_float16
    {
        return Err(Fault::unsupported(
            "vk.native_shader: preserved F16 execution modes require the enabled independent ALU contract; recompile with preserved_float16 disabled",
        ));
    }
    if opcode == 16
        && inst.len() == 4
        && inst[2] == 4460
        && inst[3] == 32
        && !logical.denorm_flush_32
    {
        return Err(Fault::unsupported(
            "vk.native_shader: DenormFlushToZero 32 requires the device's independent 32-bit flush; recompile with denorm_flush_32 disabled",
        ));
    }
    if opcode == 17 && inst.len() == 2 && inst[1] == 4465 && !logical.denorm_flush_32 {
        return Err(Fault::unsupported(
            "vk.native_shader: DenormFlushToZero requires shaderDenormFlushToZeroFloat32; recompile with denorm_flush_32 disabled",
        ));
    }
    if opcode == 17
        && inst.len() == 2
        && matches!(inst[1], 5345 | 5346)
        && !logical.vulkan_memory_model
    {
        return Err(Fault::unsupported(
            "vk.native_shader: Vulkan memory model with device scope is not enabled",
        ));
    }
    if opcode == 17 && inst.len() == 2 && inst[1] == 6022 {
        // The enabled matrix configuration is the qualified compute F16
        // wave32 tile, not blanket support for arbitrary stages/shapes.
        if !logical.cooperative_matrix
            || stage != vk::ShaderStageFlags::COMPUTE
            || !options.subgroup32.contains(stage)
        {
            return Err(Fault::unsupported(
                "vk.native_shader: CooperativeMatrixKHR requires qualified compute wave32 hardware; recompile with cooperative_matrix disabled",
            ));
        }
    }
    Ok(())
}
