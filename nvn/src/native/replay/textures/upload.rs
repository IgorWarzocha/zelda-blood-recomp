use super::*;
impl Executor {
    pub(super) fn upload_texture_storage(
        &mut self,
        serial: u64,
        id: u64,
        desc: layout::TexDesc,
        geometry: layout::Layout,
        extent: v::Extent3D,
        info: layout::FormatInfo,
        astc: bool,
        bytes: Vec<u8>,
    ) -> Result<(), Error> {
        let shadow = self.textures[&serial].shadow.clone();
        if self.textures[&serial].progress.pending() {
            return Err(Error::Unsupported(
                "source upload overtook image canonical completion".into(),
            ));
        }
        let mut canonical = shadow.lock().map_err(|_| Error::Argument)?;
        if canonical.bytes != bytes {
            for layer in 0..geometry.layers {
                for level in 0..desc.level_count() {
                    let geometry =
                        layout::level_geometry(&desc, level, layer).map_err(texture_error)?;
                    let size = usize::try_from(
                        u64::from(geometry.row_bytes)
                            * u64::from(geometry.rows)
                            * u64::from(geometry.slices),
                    )
                    .map_err(|_| Error::Argument)?;
                    let mut linear = vec![0; size];
                    layout::detile(
                        &desc,
                        level,
                        layer,
                        &bytes,
                        &mut linear,
                        geometry.row_bytes as usize,
                    )
                    .map_err(texture_error)?;
                    let extent = v::Extent3D {
                        width: (extent.width >> level).max(1),
                        height: (extent.height >> level).max(1),
                        depth: (extent.depth >> level).max(1),
                    };
                    if astc {
                        self.gpu
                            .upload_astc_texture(
                                id,
                                [info.block.width, info.block.height],
                                desc.format >= 0x87,
                                &[g::TextureUpload {
                                    level,
                                    layer,
                                    offset: v::Offset3D::default(),
                                    extent,
                                    bytes: &linear,
                                }],
                            )
                            .map_err(Error::Renderer)?;
                    } else if info.depth && info.stencil {
                        let (depth, stencil) =
                            super::super::texels::split_depth_stencil(info, &linear)?;
                        for (aspect, bytes) in [
                            (v::ImageAspectFlags::DEPTH, &depth),
                            (v::ImageAspectFlags::STENCIL, &stencil),
                        ] {
                            self.gpu
                                .upload_texture_aspect(
                                    id,
                                    aspect,
                                    &[g::TextureUpload {
                                        level,
                                        layer,
                                        offset: v::Offset3D::default(),
                                        extent,
                                        bytes,
                                    }],
                                )
                                .map_err(Error::Renderer)?;
                        }
                    } else {
                        let linear = super::super::texels::upload(info, linear)?;
                        self.gpu
                            .upload_texture(
                                id,
                                &[g::TextureUpload {
                                    level,
                                    layer,
                                    offset: v::Offset3D::default(),
                                    extent,
                                    bytes: &linear,
                                }],
                            )
                            .map_err(Error::Renderer)?;
                    }
                }
            }
            canonical.bytes = bytes;
        }
        Ok(())
    }
}
