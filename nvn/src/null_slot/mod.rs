//! An unregistered slot zero is a native null TIC only while its actual bytes
//! are empty. Set the live shader-directory element on the GPU at the use.
use crate::{Device, Error, PhysicalSlice, PhysicalUse, Pipeline, Recorder, ShaderPacket};
use ash::vk;
use std::sync::Arc;

#[derive(Clone)]
pub struct NullCheck {
    pipeline: Pipeline,
    packet: ShaderPacket,
}

impl Device {
    pub fn null_check(&mut self, slot: u64, element: PhysicalSlice) -> Result<NullCheck, Error> {
        if !self.caps().null_descriptor
            || element.size() != 4
            || element.address() % 4 != 0
            || !element.is_private_data()
            || !element.writable
            || slot % 4 != 0
        {
            return Err(Error::Invalid(
                "null TIC requires a native null descriptor and private element",
            ));
        }
        let slot = self.binding(slot, 32)?;
        let pipeline = if let Some(p) = &self.null_pipeline {
            p.clone()
        } else {
            let code =
                ash::util::read_spv(&mut std::io::Cursor::new(include_bytes!("check.comp.spv")))
                    .map_err(|_| Error::Invalid("invalid null TIC shader"))?;
            let stage = native_vk::graphics::DeviceShaderStage {
                stage: vk::ShaderStageFlags::COMPUTE,
                spirv: &code,
                specialization: &[],
                subgroup32: false,
                full_subgroups: false,
            };
            let p = self.pipeline_compiler().install(
                &[],
                vk::PipelineBindPoint::COMPUTE,
                stage.stage,
                None,
                |layout| unsafe {
                    native_vk::graphics::create_device_compute(&self.context().vk, layout, &stage)
                },
            )?;
            self.null_pipeline = Some(p.clone());
            p
        };
        let mut roots = [0; 8];
        roots[..2].copy_from_slice(&[slot.address(), element.address()]);
        Ok(NullCheck {
            pipeline,
            packet: ShaderPacket {
                roots,
                uses: Arc::from([
                    PhysicalUse {
                        range: slot,
                        write: false,
                    },
                    PhysicalUse {
                        range: element,
                        write: true,
                    },
                ]),
                materials: Default::default(),
                qualifiers: Default::default(),
                null_checks: Default::default(),
            },
        })
    }
}
impl NullCheck {
    pub(crate) fn record(&self, r: &mut Recorder<'_>) -> Result<(), Error> {
        r.dispatch(&self.pipeline, &self.packet, [1; 3])
    }
}
