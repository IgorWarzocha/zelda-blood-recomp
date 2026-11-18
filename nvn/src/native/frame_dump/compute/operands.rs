//! Explicit original-dispatch inputs; no descriptor-directory sweep.
use super::{Error, FrameDump, Stage, input, v};
use crate::native::provenance::ImageIdentity;
use std::ffi::OsString;

#[derive(Debug)]
pub(in crate::native) struct OperandSelection {
    pub images: Vec<Image>,
    pub banks: Vec<(u8, u64)>,
}

#[derive(Debug)]
pub(in crate::native) struct Image {
    pub binding: u32,
    pub element: u32,
    level: u32,
    layer: u32,
    format: v::Format,
}

pub(in crate::native) struct OperandFile {
    pub suffix: String,
    pub description: String,
    pub bytes: Vec<u8>,
}

impl OperandSelection {
    pub(in crate::native::frame_dump) fn parse(
        value: OsString,
        stage: Stage,
    ) -> Result<Self, Error> {
        if stage != Stage::ComputeOutput {
            return Err(Error::FrameDump(
                "ZELDA_FRAME_DUMP_COMPUTE_OPERANDS requires STAGE=compute-output".into(),
            ));
        }
        let invalid = || {
            Error::FrameDump(
                "ZELDA_FRAME_DUMP_COMPUTE_OPERANDS expects BINDING.ELEMENT.MIP.LAYER=VK_FORMAT,...;BANK=PREFIX_BYTES,... (up to four distinct planes and four banks, 4..4096 aligned bytes per bank)"
                    .into(),
            )
        };
        let (image_specs, bank_specs) = value
            .to_str()
            .and_then(|s| s.split_once(';'))
            .ok_or_else(invalid)?;
        let mut images: Vec<Image> = Vec::new();
        for spec in image_specs.split(',').filter(|_| !image_specs.is_empty()) {
            let (slot, format) = spec.split_once('=').ok_or_else(invalid)?;
            let mut dims = slot.split('.');
            let mut indices = [0; 4];
            for index in &mut indices {
                *index = dims
                    .next()
                    .and_then(|n| n.parse().ok())
                    .ok_or_else(invalid)?;
            }
            let [binding, element, level, layer] = indices;
            let format = format.parse().ok().filter(|&n| n > 0).ok_or_else(invalid)?;
            if dims.next().is_some()
                || images.len() == 4
                || images.iter().any(|old| {
                    (old.binding, old.element, old.level, old.layer)
                        == (binding, element, level, layer)
                })
            {
                return Err(invalid());
            }
            images.push(Image {
                binding,
                element,
                level,
                layer,
                format: v::Format::from_raw(format),
            });
        }
        let mut banks = Vec::new();
        for spec in bank_specs.split(',').filter(|_| !bank_specs.is_empty()) {
            let (bank, bytes) = spec.split_once('=').ok_or_else(invalid)?;
            let bank: u8 = bank.parse().map_err(|_| invalid())?;
            let bytes: u64 = bytes.parse().map_err(|_| invalid())?;
            if usize::from(bank) >= shader::native::CBUF_COUNT
                || !(4..=4096).contains(&bytes)
                || bytes % 4 != 0
                || banks.len() == 4
                || banks.iter().any(|&(old, _)| old == bank)
            {
                return Err(invalid());
            }
            banks.push((bank, bytes));
        }
        if images.is_empty() && banks.is_empty() {
            return Err(invalid());
        }
        Ok(Self { images, banks })
    }
}

impl Image {
    pub(in crate::native) fn plane(&self, texture: &ImageIdentity) -> Result<input::Plane, Error> {
        let view = texture.native_view;
        if view.format != self.format
            || texture.native_format != self.format
            || view.aspect != v::ImageAspectFlags::COLOR
            || !view.usage.contains(v::ImageUsageFlags::SAMPLED)
        {
            return Err(Error::FrameDump(format!(
                "compute input view does not match {self:?}"
            )));
        }
        input::sampled_view(texture, input::InputPolicy::OperationSampled)?
            .plane(self.level, self.layer)
    }
}

impl FrameDump {
    pub(in crate::native) fn compute_operands(&self) -> Option<&OperandSelection> {
        self.compute_operands.as_ref()
    }
}
