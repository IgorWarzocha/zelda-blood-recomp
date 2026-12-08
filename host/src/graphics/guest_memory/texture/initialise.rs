//! An unpackaged wrapper owns captured builder bytes, never a fresh read of
//! the guest builder after deciding that initialization has no upload.
use super::*;

pub(in crate::graphics) struct UnpackagedTexture {
    builder: [u8; 88],
}

impl UnpackagedTexture {
    pub(in crate::graphics) fn capture(call: &Call<'_>) -> Result<Option<Self>, BootFault> {
        let builder = call.read_array::<88>(call.cpu.x[1])?;
        Ok((u64_at(&builder, 80) == 0).then_some(Self { builder }))
    }

    /// Initialize an unpackaged texture (`packaged == 0`) using only the shared
    /// `PoolObjects` and `TextureObjects` mirrors, completely off `owners.gpu`.
    /// Caller holds a short `metadata` read lease so the pool stays live.
    pub(in crate::graphics) fn initialize_shared(
        self,
        pools: &pool::PoolObjects,
        textures: &TextureObjects,
        call: &mut Call<'_>,
    ) -> Result<(), BootFault> {
        let b = &self.builder;
        let obj = call.cpu.x[0];
        let desc = builder::description(&b[8..48]);
        let geom = layout::layout(&desc).map_err(fault)?;
        let pool_obj = u64_at(b, 48);
        let offset = u64_at(b, 56);
        let (pool, storage) = pools.range(pool_obj, offset, geom.size)?;
        if offset % geom.alignment != 0 {
            return Err(fault(("unaligned NVN texture", offset, geom.alignment)));
        }
        pool.ensure_backed(offset, geom.size)?;
        let serial = textures.next_serial()?;
        let external_epoch = textures.external_epoch.load(Ordering::Acquire);
        let space = crate::active::with_rest(|r| r.space.clone());
        publish_texture(
            &textures.objects,
            &textures.shared,
            &textures.aliases,
            space,
            pool,
            pool_obj,
            offset,
            storage,
            desc,
            geom,
            serial,
            external_epoch,
            None,
            b,
            call,
            obj,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn publish_texture(
    objects: &TextureMap,
    shared: &Arc<std::sync::Mutex<sharing::Cache>>,
    aliases: &aliases::Registry,
    space: crate::map::SharedSpace,
    pool: Arc<Pool>,
    pool_obj: u64,
    offset: u64,
    storage: u64,
    desc: TexDesc,
    geom: Layout,
    serial: u64,
    external_epoch: u64,
    initial: Option<Vec<u8>>,
    b: &[u8; 88],
    call: &mut Call<'_>,
    obj: u64,
) -> Result<(), BootFault> {
    let mut object = [0; 128];
    object[..4].copy_from_slice(b"TEX\0");
    object[4..44].copy_from_slice(&b[8..48]);
    object[44..53].copy_from_slice(&b[64..73]);
    put64(&mut object, 56, geom.size);
    put64(&mut object, 64, geom.layer_size);
    put32(&mut object, 72, geom.alignment as u32);
    put32(&mut object, 76, geom.layers);
    put32(&mut object, 88, geom.tile_h);
    put32(&mut object, 92, geom.tile_d);
    put64(&mut object, 96, storage);
    put64(&mut object, 104, pool_obj);
    put64(&mut object, 112, offset);
    put64(&mut object, 120, serial);
    call.write(obj, &object)?;
    let swizzle = builder::selectors(&b[8..48]);
    let depth_stencil = u32::from(b[73]);
    let packaged = initial.is_some();
    objects.insert(
        obj,
        Arc::new(Texture {
            shared: shared.clone(),
            serial,
            space,
            pool,
            desc,
            layout: geom,
            storage,
            swizzle,
            depth_stencil,
            single_window_image: matches!(desc.target, 1 | 7)
                && desc.samples <= 1
                && desc.level_count() == 1
                && geom.layers == 1
                && !matches!(desc.format, 0x31..=0x36),
            packaged,
            external_epoch,
            needs_storage: AtomicBool::new(false),
            image: std::sync::Mutex::new(image::State::new(initial)),
            aliases: aliases.clone(),
        }),
    )?;
    call.cpu.x[0] = 1;
    Ok(())
}

impl Resources {
    pub(in crate::graphics::guest_memory) fn initialize_texture(
        &mut self,
        device: &mut nvn::Device,
        call: &mut Call<'_>,
        b: &[u8; 88],
    ) -> Result<(), BootFault> {
        let obj = call.cpu.x[0];
        let desc = builder::description(&b[8..48]);
        let geom = layout::layout(&desc).map_err(fault)?;
        let pool_obj = u64_at(b, 48);
        let pool = self.pools.get(pool_obj)?;
        let offset = u64_at(b, 56);
        let storage = self.pool_range(pool_obj, offset, geom.size)?;
        if offset % geom.alignment != 0 {
            return Err(fault(("unaligned NVN texture", offset, geom.alignment)));
        }
        pool.ensure_backed(offset, geom.size)?;
        let packaged = u64_at(b, 80);
        let initial = if packaged == 0 {
            None
        } else {
            let bytes = call.read(packaged, length(geom.size)?)?;
            if let Some(source) = pool.source {
                call.write(add(source, offset)?, &bytes)?;
                if pool.native.is_some() && !pool.is_direct_coherent() {
                    let slice = pool.physical(offset, geom.size)?;
                    device
                        .record_direct(|r| r.upload_physical(&slice, &bytes))
                        .map_err(fault)?;
                    device.flush_direct().map_err(fault)?;
                }
                self.aliases
                    .mark_raw_write(pool.serial, offset..offset + geom.size);
                None
            } else {
                self.textures
                    .shared
                    .lock()
                    .map_err(fault)?
                    .external_seed()?;
                self.textures.external_epoch.fetch_add(1, Ordering::Release);
                let spans = self.pools.storage_spans(storage, geom.size)?;
                device
                    .record_direct(|r| {
                        let mut cursor = 0usize;
                        for span in &spans {
                            let end = cursor + span.bytes as usize;
                            let slice = span
                                .pool
                                .physical(span.offset, span.bytes)
                                .map_err(|_| nvn::Error::Address(span.offset))?;
                            r.upload_physical(&slice, &bytes[cursor..end])?;
                            cursor = end;
                        }
                        Ok(())
                    })
                    .map_err(fault)?;
                device.flush_direct().map_err(fault)?;
                for span in &spans {
                    self.aliases
                        .mark_raw_write(span.pool.serial, span.offset..span.offset + span.bytes);
                }
                Some(bytes)
            }
        };
        let serial = next_texture_serial(&self.textures.serial)?;
        let external_epoch = self.textures.external_epoch.load(Ordering::Acquire);
        let space = self
            .space
            .clone()
            .ok_or_else(|| fault("NVN texture without an address space"))?;
        publish_texture(
            &self.textures.objects,
            &self.textures.shared,
            &self.aliases,
            space,
            pool,
            pool_obj,
            offset,
            storage,
            desc,
            geom,
            serial,
            external_epoch,
            initial,
            b,
            call,
            obj,
        )
    }
}
