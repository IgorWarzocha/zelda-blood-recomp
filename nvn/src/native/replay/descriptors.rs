use super::{Error, Executor, Range, Runtime};
use shader::{C0Layout, TranslatedShader};

impl Executor {
    fn gpu_uniform(
        &mut self,
        runtime: &Runtime,
        uniform: Range,
        size: usize,
        transients: &mut Vec<u64>,
    ) -> Result<(u64, u64, u64), Error> {
        let spans = runtime.gpu_spans(uniform.address, uniform.size)?;
        let (bytes, mut captured) = runtime.captured_uniform(uniform.address, size)?;
        // GPU ownership overrides only its exact bytes. The rest must retain
        // the frontend capture, not CPU stores made after submission returned.
        self.mask_gpu_uniform_capture(&spans, &mut captured)?;
        if captured.iter().all(|valid| *valid) {
            return self.transient(&bytes, transients);
        }
        let length = uniform.size;
        let id = if captured.iter().any(|valid| *valid) {
            self.transient(&bytes, transients)?.0
        } else {
            let id = self.id()?;
            self.gpu
                .create_buffer(id, length.max(16))
                .map_err(Error::Renderer)?;
            transients.push(id);
            id
        };
        // Compose mixed CPU/GPU inputs in VRAM: the initial immutable upload
        // supplies captured bytes; queued copies replace only uncovered runs.
        let mut base = 0usize;
        for span in spans {
            let end = base + usize::try_from(span.size).map_err(|_| Error::Argument)?;
            let mut at = base;
            while at < end {
                if captured[at] {
                    at += 1;
                    continue;
                }
                let start = at;
                while at < end && !captured[at] {
                    at += 1;
                }
                let (source, offset, size) = self.range(
                    runtime,
                    Range {
                        address: uniform.address + start as u64,
                        size: (at - start) as u64,
                    },
                )?;
                self.gpu
                    .copy_buffer(source, offset, id, start as u64, size)
                    .map_err(Error::Renderer)?;
            }
            base = end;
        }
        Ok((id, 0, length))
    }

    pub(super) fn descriptors(
        &mut self,
        runtime: &Runtime,
        shader: &TranslatedShader,
        control: &[u8],
        code: &[u8],
        transients: &mut Vec<u64>,
    ) -> Result<(Vec<vk::BufferBinding>, Vec<(u64, u64, u64)>), Error> {
        let stage = nvn_stage(shader.stage);
        let mut bindings = Vec::new();
        let mut written = Vec::new();
        let mut support = support(self.viewport_size, self.point_size);
        self.storage_addresses[stage * 48 * 16..(stage + 1) * 48 * 16].fill(0);
        let mut storage_ranges = Vec::new();
        for resource in &shader.storage_buffers {
            if !resource.native_word_code.is_empty() {
                return Err(Error::Unsupported("dynamic bindless storage table".into()));
            }
            let guarded = resource.flags & shader::SSBO_GUARDED != 0;
            let range = if guarded {
                self.guarded_storage(runtime, resource, shader, control, code, stage)?
            } else {
                self.storage(runtime, resource, stage)?
            };
            if guarded {
                let slot = usize::try_from(resource.slot)
                    .ok()
                    .filter(|&slot| slot < 48)
                    .ok_or(Error::Argument)?;
                let at = (stage * 48 + slot) * 16;
                self.storage_addresses[at..at + 8].copy_from_slice(&range.address.to_le_bytes());
            }
            storage_ranges.push(range);
        }
        support[1408..].copy_from_slice(&self.storage_addresses);
        let range = self.transient(&support, transients)?;
        bindings.push(binding(0, 0, range));
        for resource in &shader.uniform_buffers {
            for element in 0..resource.count.max(1) {
                let slot = i32::from(resource.slot) + i32::from(element);
                let range = match slot {
                    0 => {
                        let bytes = if let Some(layout) = shader.c0 {
                            self.c0(layout, stage)?
                        } else {
                            self.driver_bank(stage)?
                        };
                        self.transient(&bytes, transients)?
                    }
                    1 => {
                        let offset =
                            u32::from_le_bytes(control[0x700..0x704].try_into().unwrap()) as usize;
                        self.transient(code.get(offset..).ok_or(Error::Argument)?, transients)?
                    }
                    17 if stage != 2 => {
                        let bytes: Vec<_> = self.roots[stage][0]
                            .iter()
                            .flat_map(|word| word.to_le_bytes())
                            .collect();
                        self.transient(&bytes, transients)?
                    }
                    3..=20 => {
                        let uniform = self.ubos[stage][(slot - 3) as usize];
                        if uniform.address == 0 || uniform.size == 0 || uniform.size > 65536 {
                            return Err(Error::Unsupported(format!(
                                "uniform descriptor stage={stage}, slot={slot}, address={:#x}, size={:#x}",
                                uniform.address, uniform.size
                            )));
                        }
                        let size = usize::try_from(uniform.size).map_err(|_| Error::Argument)?;
                        self.gpu_uniform(runtime, uniform, size, transients)
                            .map_err(|error| {
                                error.context(format!(
                                    "uniform descriptor stage={stage}, slot={slot}, binding={}",
                                    resource.binding
                                ))
                            })?
                    }
                    _ => return Err(Error::Unsupported(format!("uniform bank {slot}"))),
                };
                bindings.push(binding(resource.binding, element, range));
            }
        }
        for (resource, mut range) in shader.storage_buffers.iter().zip(storage_ranges) {
            if range.address == 0 && resource.flags & shader::SSBO_GUARDED != 0 {
                let range = self.transient(&[0; 16], transients)?;
                for element in 0..resource.count.max(1) {
                    bindings.push(binding(resource.binding, element, range));
                }
                continue;
            }
            let alignment = u64::from(self.storage_alignment).max(1);
            let lead = range.address % alignment;
            range.address -= lead;
            if range.size != 0 {
                range.size = range.size.checked_add(lead).ok_or(Error::Argument)?;
            }
            if resource.flags & shader::SSBO_WRITTEN != 0 {
                let spans = if range.size == 0 {
                    vec![runtime.gpu_contiguous(range.address)?]
                } else {
                    runtime.gpu_spans(range.address, range.size)?
                };
                // Establish ownership before range() can snapshot/upload a
                // mirror. An earlier CPU reservation finishes before that
                // snapshot; later CPU access waits for this physical epoch.
                runtime.pending_gpu_spans(&spans)?;
            }
            let range = self.range(runtime, range).map_err(|error| {
                error.context(format!(
                    "storage descriptor stage={stage}, slot={}, binding={}, flags={:#x}",
                    resource.slot, resource.binding, resource.flags
                ))
            })?;
            if resource.flags & shader::SSBO_WRITTEN != 0 {
                written.push(range);
            }
            for element in 0..resource.count.max(1) {
                bindings.push(binding(resource.binding, element, range));
            }
        }
        Ok((bindings, written))
    }

    pub(super) fn c0(&self, layout: C0Layout, stage: usize) -> Result<Vec<u8>, Error> {
        if layout.ubos > 16
            || layout.ssbos > 16
            || layout.images > 32
            || layout.textures > 128
            || layout.roots.iter().any(|&n| n > 64)
        {
            return Err(Error::Argument);
        }
        let end = root_end(layout)
            + usize::from(layout.ubos + layout.ssbos) * 16
            + usize::from(layout.textures + layout.images) * 8;
        if end > 0x800 {
            return Err(Error::Argument);
        }
        let mut bytes = vec![0; 0x800];
        let mut at = 0x10;
        for (root, &count) in self.roots[stage].iter().zip(&layout.roots) {
            for &word in &root[..usize::from(count)] {
                bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
                at += 4;
            }
            at = (at + 15) & !15;
        }
        for array in [
            &self.ubos[stage][..usize::from(layout.ubos)],
            &self.ssbos[stage][..usize::from(layout.ssbos)],
        ] {
            for range in array {
                put_range(&mut bytes, at, *range)?;
                at += 16;
            }
        }
        self.mesh_driver(stage, &mut bytes);
        Ok(bytes)
    }

    pub(super) fn driver_bank(&self, stage: usize) -> Result<Vec<u8>, Error> {
        let mut bytes = vec![0; 0x1000];
        for (index, range) in self.ubos[stage][..16].iter().enumerate() {
            put_range(&mut bytes, 0x210 + index * 16, *range)?;
        }
        for (index, range) in self.ssbos[stage].iter().enumerate() {
            put_range(
                &mut bytes,
                (match stage {
                    0 => 0x110,
                    1 => 0x510,
                    2 => 0x410,
                    6 => 0x670,
                    7 => 0x770,
                    _ => 0x310,
                }) + index * 16,
                *range,
            )?;
        }
        self.mesh_driver(stage, &mut bytes);
        Ok(bytes)
    }
}

fn binding(
    binding: u16,
    element: u16,
    (buffer, offset, size): (u64, u64, u64),
) -> vk::BufferBinding {
    vk::BufferBinding {
        binding: u32::from(binding),
        element: u32::from(element),
        buffer,
        offset,
        size,
    }
}
pub(super) fn root_end(layout: C0Layout) -> usize {
    0x10 + layout
        .roots
        .iter()
        .map(|&n| ((usize::from(n) + 3) & !3) * 4)
        .sum::<usize>()
}
fn put_range(bytes: &mut [u8], at: usize, range: Range) -> Result<(), Error> {
    bytes[at..at + 8].copy_from_slice(&range.address.to_le_bytes());
    bytes[at + 8..at + 12].copy_from_slice(
        &u32::try_from(range.size)
            .map_err(|_| Error::Argument)?
            .to_le_bytes(),
    );
    Ok(())
}
fn support([width, height]: [f32; 2], point_size: f32) -> Vec<u8> {
    let mut bytes = vec![0; 1408 + 8 * 48 * 16];
    for index in 0..73 {
        bytes[192 + index * 16..196 + index * 16].copy_from_slice(&1f32.to_le_bytes());
    }
    for (offset, value) in [
        (144, if width > 0. { 2. / width } else { 0. }),
        (148, if height > 0. { 2. / height } else { 0. }),
        (160, width),
        (164, height),
        (1392, point_size),
    ] {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

pub(super) fn nvn_stage(stage: shader::Stage) -> usize {
    match stage {
        shader::Stage::Vertex => 0,
        shader::Stage::Fragment => 1,
        shader::Stage::Geometry => 2,
        shader::Stage::TessControl => 3,
        shader::Stage::TessEval => 4,
        shader::Stage::Compute => 5,
        shader::Stage::Task => 6,
        shader::Stage::Mesh => 7,
    }
}
