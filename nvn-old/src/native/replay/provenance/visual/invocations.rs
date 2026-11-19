//! Private selected-draw shader output storage, never a guest buffer or root.
use super::*;
use crate::native::DeviceSession;
mod fragment;

const SLOTS: usize = 12 * 64;
const VERTEX_BYTES: u64 = 16 + SLOTS as u64 * 64;
pub(in crate::native::replay) const BYTES: u64 = VERTEX_BYTES + fragment::BYTES;
const COOKIE: u32 = 0x56534331;

pub(in crate::native::replay) struct Invocations {
    pub(in crate::native::replay) buffer: u64,
    pub(in crate::native::replay) address: u64,
    pub(in crate::native::replay) spirv: Option<(Arc<[u32]>, Arc<[u32]>)>,
}

impl Invocations {
    pub(in crate::native::replay) fn usage(&self) -> vk::NativeBufferUse {
        vk::NativeBufferUse {
            buffer: self.buffer,
            offset: 0,
            size: BYTES,
            write: true,
            stages: vk::graphics::api::ShaderStageFlags::VERTEX
                | vk::graphics::api::ShaderStageFlags::FRAGMENT,
        }
    }

    pub(super) fn readback(&self) -> vk::BufferReadback {
        vk::BufferReadback {
            buffer: self.buffer,
            offset: 0,
            size: BYTES,
        }
    }

    pub(super) fn describe(&self, metadata: &mut String) -> Result<(), Error> {
        let spirv = self.spirv.as_ref().ok_or_else(|| {
            Error::FrameDump(
                "selected shader invocation buffer has no actual instrumented module pair".into(),
            )
        })?;
        let _ = writeln!(
            metadata,
            "glyph_vs_output_v1 buffer={} address={:#x} bytes={VERTEX_BYTES} total_private_bytes={BYTES} actual_spirv_words={} binary_sidecar=glyph-vs-output-v1.spv header_words=4 slots={SLOTS} stride_words=16 slot=InstanceIndex*12+VertexIndex bound_vertex=12 bound_instance=64 cookie={COOKIE:#x} header0=out_of_range_invocations slot_words=invocation_count,completion_cookie,VertexIndex,InstanceIndex,clip_x,clip_y,clip_z,clip_w,loc0_w,loc1_w,loc8_x,loc8_y,flat14_x_raw,loc13_x,reserved,reserved; first invocation writes payload, normal shader outputs retained",
            self.buffer,
            self.address,
            spirv.0.len()
        );
        fragment::describe(metadata, self.address + VERTEX_BYTES, spirv.1.len());
        Ok(())
    }

    pub(super) fn evidence(
        &self,
        mut bytes: Vec<u8>,
        metadata: &mut String,
        physical: &mut Vec<(String, Vec<u8>)>,
    ) -> Result<(), Error> {
        if bytes.len() as u64 != BYTES {
            return Err(Error::FrameDump(
                "vertex invocation ticket size changed".into(),
            ));
        }
        let fragments = bytes.split_off(VERTEX_BYTES as usize);
        let words: Vec<_> = bytes
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        let (mut observed, mut completed) = (0, 0);
        for slot in 0..SLOTS {
            let r = &words[4 + slot * 16..4 + (slot + 1) * 16];
            if r[0] == 0 {
                continue;
            }
            observed += 1;
            let status = if r[1] == COOKIE {
                completed += 1;
                "COMPLETE"
            } else {
                "INCOMPLETE"
            };
            let floats: Vec<_> = r[4..12].iter().copied().map(f32::from_bits).collect();
            let _ = writeln!(
                metadata,
                "glyph_vs_slot slot={slot} status={status} invocations={} cookie={:#x} vertex={} instance={} clip_loc0w_loc1w_uv={floats:?} flat14x_raw={:#x} loc13x={} raw_words={r:08x?}",
                r[0],
                r[1],
                r[2],
                r[3],
                r[12],
                f32::from_bits(r[13])
            );
        }
        let _ = writeln!(
            metadata,
            "glyph_vs_output_summary capacity_slots={SLOTS} observed_slots={observed} completed_slots={completed} unobserved_slots={} out_of_range_invocations={} expected_slot_coverage=UNKNOWN_ACTUAL_INVOCATIONS_ONLY physically_completed=true older_shader_faults_validated=true; missing slots do not prove no rasterization or successful execution; raw sidecar retains every slot",
            SLOTS - observed,
            words[0]
        );
        physical.push(("glyph-vs-output-v1".into(), bytes));
        let spirv = self.spirv.as_ref().ok_or(Error::Argument)?;
        physical.push((
            "glyph-vs-output-v1.spv".into(),
            spirv.0.iter().flat_map(|w| w.to_le_bytes()).collect(),
        ));
        physical.push((
            "glyph-fs-output-v1.spv".into(),
            spirv.1.iter().flat_map(|w| w.to_le_bytes()).collect(),
        ));
        fragment::evidence(fragments, metadata, physical)?;
        Ok(())
    }
}

impl Executor {
    pub(in crate::native::replay) fn prepare_vertex_invocations(
        &mut self,
        runtime: &DeviceSession,
        stages: &[super::super::super::native_shader::Prepared],
        area: vk::graphics::api::Rect2D,
        formats: &[vk::graphics::api::Format],
        instances: u32,
        indirect: bool,
        transients: &mut Vec<u64>,
    ) -> Result<Option<Invocations>, Error> {
        let Some(dump) = runtime
            .frame_dump
            .as_ref()
            .filter(|dump| dump.operation_pending())
        else {
            return Ok(None);
        };
        if self.visual_capture.is_some()
            || !dump.operation_accepts_launch(instances, indirect)
            || !dump.operation_target_matches(area, formats)
            || !stages
                .iter()
                .any(|s| dump.capture_producer_source(s.identity))
            || !dump
                .operation_accepts_sources(&stages.iter().map(|s| s.identity).collect::<Vec<_>>())?
        {
            return Ok(None);
        }
        if !self.gpu.vertex_pipeline_stores_and_atomics_supported() {
            return Err(Error::FrameDump(
                "selected vertex output capture requires vertexPipelineStoresAndAtomics".into(),
            ));
        }
        if !self.gpu.fragment_stores_and_atomics_supported() {
            return Err(Error::FrameDump(
                "selected fragment output capture requires fragmentStoresAndAtomics".into(),
            ));
        }
        let buffer = self.id()?;
        self.gpu
            .create_buffer(buffer, BYTES)
            .map_err(Error::Renderer)?;
        transients.push(buffer);
        self.gpu
            .upload(buffer, 0, &vec![0; BYTES as usize])
            .map_err(Error::Renderer)?;
        let address = self
            .gpu
            .buffer_device_address(buffer, 0, BYTES)
            .map_err(Error::Renderer)?;
        if address == 0 || address % 16 != 0 {
            return Err(Error::FrameDump(
                "vertex output capture BDA is not nonzero 16-byte aligned".into(),
            ));
        }
        Ok(Some(Invocations {
            buffer,
            address,
            spirv: None,
        }))
    }
}
