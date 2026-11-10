//! Exact storage aliases transfer the live image instead of round-tripping RAM.
use super::*;

impl Executor {
    pub(super) fn reuse_texture_alias(
        &mut self,
        runtime: &Runtime,
        owner: u64,
        serial: u64,
        spans: &[Span],
    ) -> Result<bool, Error> {
        if !c_texture_fence_policy()
            || self.textures.contains_key(&serial)
            || self.operation_textures.contains(&owner)
        {
            return Ok(false);
        }
        let [span] = spans else { return Ok(false) };
        let source = runtime.textures.get(&owner).ok_or(Error::Object(owner))?;
        let target = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let resident = self.textures[&owner]
            .resident
            .as_ref()
            .ok_or(Error::Argument)?;
        if source.desc != target.desc
            || span.serial != resident.backing.serial
            || span.offset != resident.backing.offset
            || span.size != resident.backing.size
            || span.cpu_address != resident.backing.cpu_address
        {
            return Ok(false);
        }
        // This is the identical physical allocation and complete image layout,
        // not merely matching dimensions. Existing recorded commands and
        // immutable readback tickets retain the same Vulkan image/shadow.
        // Simultaneous distinct bindings stay on the explicit alias bridge.
        if !resident.dirty.is_empty() {
            runtime.track_resident_texture(serial, Some(*span))?;
        }
        runtime.track_resident_texture(owner, None)?;
        let mut texture = self.textures.remove(&owner).ok_or(Error::Argument)?;
        if let Some(resident) = texture.resident.as_mut() {
            if !resident.dirty.is_empty() {
                resident._dirty_lease = runtime.texture_owners.lease([serial]);
            }
        }
        self.textures.insert(serial, texture);
        self.texture_residents.remove(&owner);
        self.texture_residents.insert(serial);
        static REPORTED: std::sync::Once = std::sync::Once::new();
        REPORTED.call_once(|| eprintln!("nvn: EXPERIMENT exact texture alias reused resident GPU image without canonical download"));
        Ok(true)
    }
}
