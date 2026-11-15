//! Defer eligible volumes through the existing owner/consumer machinery.
use super::*;

impl Executor {
    pub(in crate::native::replay::textures) fn promote_volume_owner(
        &mut self,
        runtime: &Runtime,
        serial: u64,
    ) -> Result<(), Error> {
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        if texture.desc.target != 2
            || !runtime.replay_recording
            || self
                .textures
                .get(&serial)
                .is_some_and(|t| t.resident.is_some())
        {
            return Ok(());
        }
        if self.audit.enabled() {
            eager(
                2048,
                "3D prefix deferral retains synchronous explicit image auditing",
            );
            return Ok(());
        }
        let layout = layout::layout(&texture.desc).map_err(texture_error)?;
        let spans = runtime.gpu_spans(texture.storage, layout.size)?;
        let [backing] = spans.as_slice() else {
            eager(4096, "3D prefix deferral requires one contiguous backing");
            return Ok(());
        };
        for &other in &self.operation_textures {
            if other == serial {
                continue;
            }
            let other = runtime.textures.get(&other).ok_or(Error::Object(other))?;
            let size = layout::layout(&other.desc).map_err(texture_error)?.size;
            if runtime
                .gpu_spans(other.storage, size)?
                .iter()
                .any(|s| span_overlaps(s, backing))
            {
                eager(
                    8192,
                    "3D prefix deferral retains synchronous same-operation image aliases",
                );
                return Ok(());
            }
        }
        let stamp = if let Some(address) = backing.cpu_address {
            let stamp = runtime
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_stamp(::memory::GuestAddr::new(address), backing.size)
                .map_err(|_| Error::Argument)?;
            let Some(stamp) = stamp else {
                eager(
                    16384,
                    "3D prefix deferral has no native CPU conflict observation",
                );
                return Ok(());
            };
            let baseline = self.textures[&serial]
                .shadow
                .lock()
                .map_err(|_| Error::Argument)?
                .bytes
                .clone();
            let current = runtime.gpu_read(
                texture.storage,
                usize::try_from(layout.size).map_err(|_| Error::Argument)?,
            )?;
            if baseline.len() != current.len()
                || !self.same_texture_texels(serial, texture.desc, &baseline, &current)?
                || !runtime
                    .memory
                    .lock()
                    .map_err(|_| Error::Argument)?
                    .cpu_write_unchanged(&stamp)
                    .map_err(|_| Error::Argument)?
            {
                eager(
                    32768,
                    "3D prefix deferral could not prove an unchanged canonical conflict baseline",
                );
                return Ok(());
            }
            Some(stamp)
        } else {
            None
        };
        runtime.track_resident_texture(serial, Some(*backing))?;
        self.textures
            .get_mut(&serial)
            .ok_or(Error::Object(serial))?
            .resident = Some(Resident {
            backing: *backing,
            dirty: Vec::new(),
            pending_writes: Vec::new(),
            _dirty_lease: Default::default(),
            unsnapshotted: false,
            force_snapshot: false,
            prefix_snapshot: backing.cpu_address.is_some() && !runtime.native_gpu_guard_active(),
            cpu_stamp: stamp,
            cpu_source_stamp: None,
            overwritten: Vec::new(),
        });
        self.texture_residents.insert(serial, *backing);
        static REPORTED: std::sync::Once = std::sync::Once::new();
        REPORTED.call_once(|| eprintln!("nvn: eligible 3D writes use tracked GPU ownership and one prefix snapshot; CPU/alias consumers, cache pressure and mapping retirement retain real dependencies"));
        Ok(())
    }

    pub(in crate::native) fn forced_texture_release(&self) -> bool {
        self.texture_residents.iter().any(|s| {
            self.textures[s]
                .resident
                .as_ref()
                .is_some_and(|r| r.force_snapshot)
        })
    }
}
