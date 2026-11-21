//! Capture-only retained metadata. Contiguous capacities are exact payload sizes;
//! opaque tree/hash payload is a lower bound. Resource storage, subscription
//! indexes and separately owned compiler/source products are excluded.
use std::{collections::HashSet, fmt};
#[derive(Default)]
pub(super) struct Footprint {
    seen: HashSet<usize>,
    directories: HashSet<(u64, u64)>,
    pub private: usize,
    pub shared: usize,
    pub native: usize,
    pub opaque: usize,
    directory_bytes: u64,
    pub live: usize,
    pub sample_ns: u64,
}
impl Footprint {
    pub fn private(&mut self, id: usize, bytes: usize) -> bool {
        if !self.seen.insert(id) {
            return false;
        }
        self.private += bytes;
        true
    }
    pub fn shared(&mut self, id: usize, bytes: usize, opaque: usize) -> bool {
        if !self.seen.insert(id) {
            return false;
        }
        self.shared += bytes;
        self.opaque += opaque;
        true
    }
    pub fn native(&mut self, id: usize, bytes: usize, opaque: usize) -> bool {
        if !self.seen.insert(id) {
            return false;
        }
        self.native += bytes;
        self.opaque += opaque;
        true
    }
    pub fn directory(&mut self, address: u64, size: u64) {
        if self.directories.insert((address, size)) {
            self.directory_bytes += size;
        }
    }
}
impl fmt::Display for Footprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            private,
            shared,
            native,
            opaque,
            directory_bytes,
            live,
            sample_ns,
            ..
        } = self;
        write!(
            f,
            "material_live_owners={live} material_private_capacity_bytes={private} material_shared_capacity_bytes={shared} material_native_capacity_bytes={native} material_opaque_payload_bytes={opaque} material_directory_slice_bytes={directory_bytes} material_footprint_sample_ns={sample_ns}"
        )
    }
}
