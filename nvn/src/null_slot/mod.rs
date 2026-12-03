//! An unregistered slot zero is a native null TIC only while its actual bytes
//! are empty. Set the live shader-directory element on the GPU at the use.
use crate::{
    Device, Error, PhysicalSlice, PhysicalUse, Pipeline, Preparation, Recorder, ShaderPacket,
};
use ash::vk;
use std::sync::Arc;

#[derive(Clone)]
pub struct NullCheck {
    pipeline: Pipeline,
    packet: ShaderPacket,
}

impl Device {
    pub fn null_check(&mut self, slot: u64, element: PhysicalSlice) -> Result<NullCheck, Error> {
        self.preparation
            .null_check_physical(self.binding(slot, 32)?, element)
    }
}

impl Preparation {
    pub fn null_check_physical(
        &self,
        slot: PhysicalSlice,
        element: PhysicalSlice,
    ) -> Result<NullCheck, Error> {
        if !self.caps().null_descriptor
            || element.size() != 4
            || element.address() % 4 != 0
            || !element.is_private_data()
            || !element.writable
            || slot.size() != 32
            || slot.address() % 4 != 0
        {
            return Err(Error::Invalid(
                "null TIC requires a native null descriptor and private element",
            ));
        }
        if !Arc::ptr_eq(self.context(), &slot.span.buffer.ctx)
            || !Arc::ptr_eq(self.context(), &element.span.buffer.ctx)
        {
            return Err(Error::WrongDevice);
        }
        let mut cached = self
            .0
            .null_pipeline
            .lock()
            .map_err(|_| Error::Invalid("null TIC pipeline cache poisoned"))?;
        let pipeline = if let Some(p) = &*cached {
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
                    self.context().renderer.create_compute_pipeline(
                        layout,
                        &stage,
                        "nvn.null_check",
                    )
                },
            )?;
            *cached = Some(p.clone());
            p
        };
        drop(cached);
        let mut roots = [0; 8];
        roots[..2].copy_from_slice(&[slot.address(), element.address()]);
        Ok(NullCheck {
            pipeline,
            packet: ShaderPacket {
                diagnostic_sources: None,
                roots,
                rate_palette_push: false,
                immutable_roots: Default::default(),
                uses: vec![
                    PhysicalUse {
                        range: slot,
                        write: false,
                        read_role: crate::PhysicalReadRole::Private,
                    },
                    PhysicalUse {
                        range: element,
                        write: true,
                        read_role: crate::PhysicalReadRole::Private,
                    },
                ]
                .into(),
                materials: Default::default(),
                qualifiers: Default::default(),
                null_checks: Default::default(),
                global_writes: false,
            },
        })
    }
}
impl NullCheck {
    /// Original TIC input and device-written lookup word, in that order.
    pub(crate) fn diagnostic_operands(&self) -> (&PhysicalSlice, &PhysicalSlice) {
        let mut operands = self.packet.uses.iter();
        (
            &operands.next().unwrap().range,
            &operands.next().unwrap().range,
        )
    }

    pub fn mapping_witnesses(&self) -> impl Iterator<Item = crate::MapWitness> + '_ {
        self.packet
            .uses
            .iter()
            .flat_map(|usage| usage.range.mapping_witnesses())
    }

    /// The packet already retains every original mapped input.
    pub fn mappings_current(&self) -> bool {
        self.packet
            .uses
            .iter()
            .all(|usage| usage.range.mappings_current())
    }

    pub(crate) fn record(&self, r: &mut Recorder<'_>) -> Result<(), Error> {
        r.dispatch(&self.pipeline, &self.packet, [1; 3], None)
    }
}
