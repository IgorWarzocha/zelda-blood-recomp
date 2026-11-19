//! A bounded witness of the physical images after one exact dispatch.
use super::*;
use crate::native::{provenance::ImageIdentity, virtual_pool::Span};
use vk::graphics::api as v;
mod operands;
pub(in crate::native) use operands::{OperandFile, OperandSelection};

#[derive(Debug)]
pub(super) struct Selection {
    extent: [u32; 3],
    elements: Vec<Element>,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::native) struct Element {
    pub binding: u32,
    pub element: u32,
    format: v::Format,
}

impl Selection {
    pub(super) fn parse(value: &str) -> Result<Self, Error> {
        let invalid = || {
            Error::FrameDump(
                "compute-output TARGET must be WxHxD:BINDING.ELEMENT=VK_FORMAT (up to three distinct comma-separated elements)"
                    .into(),
            )
        };
        let (extent, bindings) = value.split_once(':').ok_or_else(invalid)?;
        let mut dimensions = extent.split('x');
        let mut extent = [0; 3];
        for dim in &mut extent {
            *dim = dimensions
                .next()
                .and_then(|n| n.parse().ok())
                .filter(|&n| n > 0)
                .ok_or_else(invalid)?;
        }
        if dimensions.next().is_some() {
            return Err(invalid());
        }
        let mut elements: Vec<Element> = Vec::new();
        for entry in bindings.split(',') {
            let (slot, format) = entry.split_once('=').ok_or_else(invalid)?;
            let (binding, element) = slot.split_once('.').ok_or_else(invalid)?;
            let binding = binding.parse().map_err(|_| invalid())?;
            let element = element.parse().map_err(|_| invalid())?;
            let format = format.parse().ok().filter(|&n| n > 0).ok_or_else(invalid)?;
            if elements.len() == 3
                || elements
                    .iter()
                    .any(|old| old.binding == binding && old.element == element)
            {
                return Err(invalid());
            }
            elements.push(Element {
                binding,
                element,
                format: v::Format::from_raw(format),
            });
        }
        Ok(Self { extent, elements })
    }
}

pub(in crate::native) struct Output {
    pub slot: Element,
    pub view: u64,
    pub handle: Option<u32>,
    pub identity: ImageIdentity,
    pub backing: Vec<Span>,
    pub plane: input::Plane,
    pub prior: u64,
    pub generation: u64,
}

impl FrameDump {
    pub(in crate::native) fn compute_output_elements(&self, source: [u8; 32]) -> &[Element] {
        match &self.target {
            Some(target::Target::Storage(selection)) if self.capture_producer_source(source) => {
                &selection.elements
            }
            _ => &[],
        }
    }

    pub(in crate::native) fn compute_output_plane(
        &self,
        slot: Element,
        identity: &ImageIdentity,
    ) -> Option<input::Plane> {
        let Some(target::Target::Storage(selection)) = &self.target else {
            return None;
        };
        let view = identity.native_view;
        if view.format != slot.format
            || identity.native_format != slot.format
            || view.aspect != v::ImageAspectFlags::COLOR
            || view.levels != 1
            || view.layers != 1
            || !view.usage.contains(v::ImageUsageFlags::STORAGE)
        {
            return None;
        }
        let plane = input::sampled_view(identity, input::InputPolicy::OperationSampled)
            .and_then(|native| native.plane(view.base_level, view.base_layer))
            .ok()?;
        ([plane.width, plane.height, plane.depth] == selection.extent).then_some(plane)
    }

    pub(in crate::native) fn write_compute_outputs(
        &self,
        source: [u8; 32],
        dispatch: &str,
        outputs: Vec<Output>,
        planes: Vec<Vec<u8>>,
        operands: Vec<OperandFile>,
    ) -> Result<(), Error> {
        let mut progress = self
            .operation_progress
            .lock()
            .map_err(|_| Error::FrameDump("compute output capture progress poisoned".into()))?;
        if self.stage != Stage::ComputeOutput
            || self.producer != Some(source)
            || !progress.sources.is_empty()
            || outputs.len() != planes.len()
            || !outputs
                .iter()
                .zip(&planes)
                .all(|(output, bytes)| output.plane.bytes == bytes.len() as u64)
        {
            return Err(Error::FrameDump("unexpected compute output witness".into()));
        }
        let path = &self.path;
        let open = |suffix: &str| {
            let mut name = path.as_os_str().to_os_string();
            name.push(suffix);
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(PathBuf::from(name))
        };
        let result = (|| -> std::io::Result<()> {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            let mut receipt = format!(
                "compute_output_v1 source={source:02x?} {dispatch}\n{CAPTURE_ALIAS_POLICY}physical_and_fault_validation=true present_observation=false executed_descriptor_selection_proven=false texel_store_coverage_proven=false pre_dispatch_operands={}\n",
                operands.len()
            );
            use std::fmt::Write as _;
            for operand in operands {
                let mut file = open(&operand.suffix)?;
                file.write_all(&operand.bytes)?;
                file.sync_all()?;
                let _ = writeln!(
                    receipt,
                    "input {} byte_len={} suffix={}",
                    operand.description,
                    operand.bytes.len(),
                    operand.suffix
                );
            }
            for (output, bytes) in outputs.into_iter().zip(planes) {
                let image = &output.identity;
                let plane = output.plane;
                let suffix = format!(
                    ".output-b{}-e{}-image-{}-generation-{}-mip-{}-layer-{}.native-format-{}.raw",
                    output.slot.binding,
                    output.slot.element,
                    image.image,
                    output.generation,
                    plane.level,
                    plane.layer,
                    image.native_format.as_raw(),
                );
                let mut raw = open(&suffix)?;
                raw.write_all(&bytes)?;
                raw.sync_all()?;
                let _ = writeln!(
                    receipt,
                    "output binding={} element={} view={} handle={:?} texture_serial={} image={} pre_generation={} post_generation={} guest_storage={:#x} native_format={:?} plane={plane:?} native_view={:?} allocation_layout={:?} allocation_backing={:x?} suffix={suffix}",
                    output.slot.binding,
                    output.slot.element,
                    output.view,
                    output.handle,
                    image.serial,
                    image.image,
                    output.prior,
                    output.generation,
                    image.storage,
                    image.native_format,
                    image.native_view,
                    image.description,
                    output.backing,
                );
            }
            let mut metadata = open(".compute-output.txt")?;
            metadata.write_all(receipt.as_bytes())?;
            metadata.sync_all()
        })();
        result.map_err(|error| {
            Error::FrameDump(format!("compute output {}: {error}", path.display()))
        })?;
        progress.sources.push(vec![source]);
        eprintln!(
            "nvn: actual GPU compute output capture complete: {}; not timing acceptance",
            path.display()
        );
        Ok(())
    }
}
