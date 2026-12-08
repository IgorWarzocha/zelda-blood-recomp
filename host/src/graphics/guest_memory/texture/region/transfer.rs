use super::*;
use crate::graphics::guest_memory::pool::StorageSpan;
use memory::GuestAddr;

struct Raw {
    runs: Vec<Run>,
    spans: Vec<StorageSpan>,
}

impl Raw {
    fn resolve(
        resources: &Resources,
        texture: &TextureBinding,
        region: &Region,
    ) -> Result<Self, BootFault> {
        let runs = region.raw_runs(texture)?;
        let mut ranges = Vec::new();
        for run in &runs {
            append_adjacent(&mut ranges, run.storage, run.bytes as u64);
        }
        let mut spans = Vec::new();
        for range in ranges {
            let at = add(texture.storage, range.start)?;
            spans.extend(resources.pools.storage_spans(at, range.end - range.start)?);
        }
        Ok(Self { runs, spans })
    }

    fn cpu_ranges(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.spans
            .iter()
            .filter_map(|s| s.pool.source.map(|a| (a + s.offset, s.bytes)))
    }

    fn encode(&self, packed: &[u8]) -> Vec<u8> {
        let mut sorted = Vec::with_capacity(packed.len());
        for r in &self.runs {
            sorted.extend_from_slice(&packed[r.packed..r.packed + r.bytes]);
        }
        sorted
    }

    fn decode(&self, sorted: &[u8]) -> Vec<u8> {
        let mut packed = vec![0; sorted.len()];
        let mut cursor = 0;
        for r in &self.runs {
            packed[r.packed..r.packed + r.bytes].copy_from_slice(&sorted[cursor..cursor + r.bytes]);
            cursor += r.bytes;
        }
        packed
    }

    fn write_cpu(&self, sorted: &[u8]) -> Result<(), BootFault> {
        with_space(|memory| {
            let mut cursor = 0;
            for s in &self.spans {
                let end = cursor + s.bytes as usize;
                if let Some(cpu) = s.pool.source {
                    memory.write(GuestAddr::new(cpu + s.offset), &sorted[cursor..end])?;
                }
                cursor = end;
            }
            Ok(())
        })
    }

    fn device_writes<'a>(
        &self,
        sorted: &'a [u8],
    ) -> Result<Vec<(nvn::PhysicalSlice, &'a [u8])>, BootFault> {
        let mut writes = Vec::new();
        let mut cursor = 0;
        for s in &self.spans {
            let end = cursor + s.bytes as usize;
            if s.pool.source.is_none() {
                writes.push((s.pool.physical(s.offset, s.bytes)?, &sorted[cursor..end]));
            }
            cursor = end;
        }
        Ok(writes)
    }

    fn read(
        &self,
        resources: &mut Resources,
        device: &mut nvn::Device,
        bytes: usize,
    ) -> Result<RawRead, BootFault> {
        let mut sorted = vec![0; bytes];
        let mut sources = Vec::new();
        let mut destinations = Vec::new();
        let mut cursor = 0;
        for s in &self.spans {
            let end = cursor + s.bytes as usize;
            if s.pool.source.is_none() {
                sources.push(s.pool.physical(s.offset, s.bytes)?);
                destinations.push(cursor..end);
            }
            cursor = end;
        }
        with_space(|memory| {
            let mut cursor = 0;
            for s in &self.spans {
                let end = cursor + s.bytes as usize;
                if let Some(cpu) = s.pool.source {
                    memory.read(GuestAddr::new(cpu + s.offset), &mut sorted[cursor..end])?;
                }
                cursor = end;
            }
            Ok(())
        })?;
        let readback = if sources.is_empty() {
            None
        } else {
            let aliases = &resources.aliases;
            device
                .record_direct(|r| {
                    for s in &self.spans {
                        if s.pool.source.is_none() {
                            aliases
                                .sync_pool_range_to_raw(r, s.pool.serial, s.offset..s.offset + s.bytes)
                                .map_err(|_| nvn::Error::Address(s.offset))?;
                        }
                    }
                    Ok(())
                })
                .map_err(fault)?;
            if let Some(sub) = device.flush_direct_if_pending().map_err(fault)? {
                device.wait(&sub).map_err(fault)?;
            }
            Some(device.begin_read_physical_ranges(&sources).map_err(fault)?)
        };
        Ok(RawRead {
            sorted,
            destinations,
            readback,
        })
    }
}

struct RawRead {
    sorted: Vec<u8>,
    destinations: Vec<Range<usize>>,
    readback: Option<nvn::Readback>,
}

impl RawRead {
    fn finish(mut self) -> Result<Vec<u8>, BootFault> {
        if let Some(readback) = self.readback {
            let data = readback.finish().map_err(fault)?;
            let mut cursor = 0;
            for destination in self.destinations {
                let end = cursor + destination.len();
                self.sorted[destination].copy_from_slice(&data[cursor..end]);
                cursor = end;
            }
        }
        Ok(self.sorted)
    }
}

impl Resources {
    pub(in crate::graphics::guest_memory::texture) fn texel_call(
        &mut self,
        device: &mut nvn::Device,
        call: &mut Call<'_>,
        op: &str,
    ) -> Result<(), BootFault> {
        let x = call.cpu.x;
        let texture = self.texture(x[0], x[1])?;
        let region = Region::new(&texture, &call.read_array::<24>(x[2])?)?;
        let aspects = transfer_aspect(&texture, op)?;
        let write = op.starts_with("Write");
        let read = op.starts_with("Read");
        let inverse = op == "InvalidateTexels";
        let strided = op.ends_with("Strided");
        let rows = if write || read {
            let args = region.cpu_rows(
                x[3],
                if strided { x[4] } else { 0 },
                if strided { x[5] } else { 0 },
            )?;
            region.rows(&args)
        } else {
            Vec::new()
        };
        let surface = texture.written_surface()?;
        let needs_raw = !read || surface.is_none();
        let raw = needs_raw
            .then(|| Raw::resolve(self, &texture, &region))
            .transpose()?;
        if write {
            let packed = read_cpu_rows(&rows, region.bytes()?)?;
            let raw = raw.unwrap();
            let sorted = raw.encode(&packed);
            let gpu = raw.device_writes(&sorted)?;
            let surface = texture.texel_destination(device, region.covers_all(&texture))?;
            let uploads = uploads(&region, aspects, &packed)?;
            device
                .record_direct(|r| {
                    for (range, bytes) in &gpu {
                        r.upload_physical(range, bytes)?;
                    }
                    r.upload_texture_regions(&surface, &uploads)
                })
                .map_err(fault)?;
            raw.write_cpu(&sorted)?;
            device.flush_direct().map_err(fault)?;
            self.aliases.note_image_write(&surface);
        } else if read {
            if let Some(surface) = surface {
                let regions = region.regions(aspects);
                let aliases = &self.aliases;
                device
                    .record_direct(|r| {
                        aliases
                            .prepare_image_use(r, &surface, false)
                            .map_err(|_| nvn::Error::Address(0))
                    })
                    .map_err(fault)?;
                if let Some(sub) = device.flush_direct_if_pending().map_err(fault)? {
                    device.wait(&sub).map_err(fault)?;
                }
                let readback = device
                    .begin_read_texture_regions(&surface, &regions)
                    .map_err(fault)?;
                call.defer_host(move || {
                    let packed = readback.finish().map_err(fault)?;
                    write_cpu_rows(&rows, &packed)?;
                    Ok(None)
                })?;
            } else {
                let raw = raw.unwrap();
                let staged = raw.read(self, device, region.bytes()?)?;
                if staged.readback.is_some() {
                    call.defer_host(move || {
                        let sorted = staged.finish()?;
                        write_cpu_rows(&rows, &raw.decode(&sorted))?;
                        Ok(None)
                    })?;
                } else {
                    write_cpu_rows(&rows, &raw.decode(&staged.sorted))?;
                }
            }
        } else {
            let raw = raw.unwrap();
            if raw.cpu_ranges().next().is_none() {
                return Ok(());
            }
            if inverse {
                if let Some(surface) = surface {
                    let regions = region.regions(aspects);
                    let aliases = &self.aliases;
                    device
                        .record_direct(|r| {
                            aliases
                                .prepare_image_use(r, &surface, false)
                                .map_err(|_| nvn::Error::Address(0))
                        })
                        .map_err(fault)?;
                    if let Some(sub) = device.flush_direct_if_pending().map_err(fault)? {
                        device.wait(&sub).map_err(fault)?;
                    }
                    let readback = device
                        .begin_read_texture_regions(&surface, &regions)
                        .map_err(fault)?;
                    call.defer_host(move || {
                        let packed = readback.finish().map_err(fault)?;
                        raw.write_cpu(&raw.encode(&packed))?;
                        Ok(None)
                    })?;
                }
            } else {
                if raw.spans.iter().any(|span| span.pool.source.is_none()) {
                    return Err(unsupported(
                        "nvnTextureFlushTexels",
                        "mixed CPU and device-only backing",
                    ));
                }
                let staged = raw.read(self, device, region.bytes()?)?;
                let packed = raw.decode(&staged.sorted);
                let surface = texture.texel_destination(device, region.covers_all(&texture))?;
                let uploads = uploads(&region, aspects, &packed)?;
                device
                    .record_direct(|r| r.upload_texture_regions(&surface, &uploads))
                    .map_err(fault)?;
                device.flush_direct().map_err(fault)?;
                self.aliases.note_image_write(&surface);
            }
        }
        Ok(())
    }
}

fn uploads<'a>(
    region: &Region,
    aspects: Aspect,
    bytes: &'a [u8],
) -> Result<Vec<nvn::TextureRegionUpload<'a>>, BootFault> {
    let stride = length(if region.volume {
        bytes.len() as u64
    } else {
        region.packed_image
    })?;
    Ok(region
        .regions(aspects)
        .into_iter()
        .zip(bytes.chunks_exact(stride))
        .map(|(region, bytes)| nvn::TextureRegionUpload { region, bytes })
        .collect())
}

fn read_cpu_rows(rows: &[(u64, u64)], size: usize) -> Result<Vec<u8>, BootFault> {
    let mut bytes = vec![0; size];
    with_space(|memory| {
        let mut cursor = 0;
        for &(address, len) in rows {
            let end = cursor + len as usize;
            memory.read(GuestAddr::new(address), &mut bytes[cursor..end])?;
            cursor = end;
        }
        Ok(())
    })?;
    Ok(bytes)
}

fn write_cpu_rows(rows: &[(u64, u64)], data: &[u8]) -> Result<(), BootFault> {
    with_space(|memory| {
        let mut cursor = 0;
        for &(address, len) in rows {
            let end = cursor + len as usize;
            memory.write(GuestAddr::new(address), &data[cursor..end])?;
            cursor = end;
        }
        Ok(())
    })
}

fn with_space<T>(
    call: impl FnOnce(&mut memory::AddressSpace) -> Result<T, memory::Error>,
) -> Result<T, BootFault> {
    crate::active::with_space(call).map_err(|detail| BootFault::Memory { detail })
}
