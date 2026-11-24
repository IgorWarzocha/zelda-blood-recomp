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

    pub(in crate::graphics) fn initialize(
        self,
        resources: &mut Resources,
        device: &mut nvn::Device,
        call: &mut Call<'_>,
    ) -> Result<(), BootFault> {
        resources.initialize_texture(device, call, &self.builder)
    }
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
        let pool = self.pools.get(u64_at(b, 48))?;
        let offset = u64_at(b, 56);
        let storage = self.pool_range(u64_at(b, 48), offset, geom.size)?;
        if offset % geom.alignment != 0 {
            return Err(fault(("unaligned NVN texture", offset, geom.alignment)));
        }
        let serial = add(self.textures.serial, 1)?;
        let packaged = u64_at(b, 80);
        let initial = if packaged == 0 {
            None
        } else {
            if self.observe(call, [(storage, geom.size), (packaged, geom.size)], true)? {
                return Ok(());
            }
            let bytes = call.read(packaged, length(geom.size)?)?;
            if let Some(source) = pool.source {
                call.write(add(source, offset)?, &bytes)?;
                None
            } else {
                self.textures
                    .shared
                    .lock()
                    .map_err(fault)?
                    .external_seed()?;
                let work = device
                    .compile(|r| r.upload(storage, &bytes))
                    .map_err(fault)?;
                self.submit_texels(device, work)?;
                Some(bytes)
            }
        };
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
        put64(&mut object, 104, u64_at(b, 48));
        put64(&mut object, 112, offset);
        put64(&mut object, 120, serial);
        call.write(obj, &object)?;
        let swizzle = builder::selectors(&b[8..48]);
        let depth_stencil = u32::from(b[73]);
        self.textures.objects.insert(
            obj,
            Arc::new(Texture {
                shared: self.textures.shared.clone(),
                serial,
                space: self
                    .space
                    .clone()
                    .ok_or_else(|| fault("NVN texture without an address space"))?,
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
                image: std::sync::Mutex::new(image::State::new(initial)),
                registry: self.images.clone(),
            }),
        );
        diagnostics::initialise(obj, call.cpu.x[30], &self.textures.objects[&obj]);
        self.textures.serial = serial;
        call.cpu.x[0] = 1;
        Ok(())
    }
}
