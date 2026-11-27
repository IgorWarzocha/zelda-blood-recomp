//! Attribute bridge-heavy points to original sealed operations and consumers.
use super::*;
use platform::frame_trace;
use std::{
    fmt::Write,
    sync::atomic::{AtomicUsize, Ordering},
};

pub(in crate::graphics::guest_memory::residency::aliases) const PROVENANCE_EVENT: &str =
    "nvn_alias_provenance";
const MIN_BRIDGES: usize = 8;
const MAX_POINTS: usize = 256;
const MAX_TARGETS: usize = 128;
const MAX_RAW_ROWS: usize = 24;
static POINTS: AtomicUsize = AtomicUsize::new(0);

impl AliasPoint {
    #[cold]
    pub(in crate::graphics::guest_memory::residency::aliases) fn trace_bridges(
        &self,
        program: &nvn::Program,
        physical: &nvn::PhysicalAccesses,
        prepared: Option<&Prepared>,
        bridges: &[Bridge],
    ) {
        if bridges.len() < MIN_BRIDGES {
            return;
        }
        let sample = POINTS.fetch_add(1, Ordering::Relaxed);
        if sample >= MAX_POINTS {
            if sample == MAX_POINTS {
                frame_trace::event(
                    PROVENANCE_EVENT,
                    format_args!("coverage=point_cap max_points={MAX_POINTS}"),
                );
            }
            return;
        }
        let source = program.input_read_provenance().0;
        let op = self.index;
        let mut raw = String::new();
        let mut raw_rows = 0;
        physical.visit_guest(|access| {
            if raw_rows < MAX_RAW_ROWS {
                let flags = u8::from(access.read)
                    | u8::from(access.write) << 1
                    | u8::from(access.overwrite) << 2;
                let _ = write!(raw, "{:x}:{:x}:{flags},", access.address, access.size);
            }
            raw_rows += 1;
        });
        let shaders: Vec<_> = program
            .diagnostic_sources_at(op)
            .iter()
            .map(crate::graphics::guest_memory::lineage::hex)
            .collect();
        let mut materials = String::new();
        for (index, material) in self.materials.iter().enumerate() {
            let selection = match prepared.map(|p| &p.groups[index]) {
                Some(Operands::Ordered { surfaces, .. }) => surfaces.as_deref(),
                Some(Operands::Existing(surfaces)) => surfaces.as_deref(),
                None => None,
            };
            let qualifier = u8::from(material.qualifier.is_some());
            let slots = material.material.descriptor_count();
            let picked = selection.map_or_else(|| "-".into(), |s| s.len().to_string());
            let _ = write!(materials, "{slots}:{qualifier}:{picked},");
        }
        frame_trace::event(
            PROVENANCE_EVENT,
            format_args!(
                "edge=point sample={sample} source={source} op={op} source_ops={} bridges={} target_rows={} raw_rows={raw_rows} raw={raw} materials={materials} shaders={}",
                program.native_commands(),
                bridges.len(),
                bridges.len().min(MAX_TARGETS),
                shaders.join(","),
            ),
        );

        // Match original geometry and surface, not a coincident backing
        // address. A to-raw producer need not be a named consumer of this op.
        let chosen = &bridges[..bridges.len().min(MAX_TARGETS)];
        let key = |image: &Image| (image.surface.identity(), Arc::as_ptr(&image.geometry));
        let mut roles: HashMap<_, u8> = chosen.iter().map(|b| (key(&b.image), 0)).collect();
        let mut observe = |group: rows::Group<'_>, flag| {
            for row in group.all() {
                if let Some(bits) = roles.get_mut(&key(&row.image)) {
                    *bits |= flag;
                }
            }
        };
        for group in self.images.iter().map(|effect| rows::Group::new(effect)) {
            observe(group, 1);
        }
        for group in self.material_groups(prepared) {
            observe(group, if group.selected { 2 } else { 4 });
        }
        for (chunk, targets) in chosen.chunks(32).enumerate() {
            let mut rows = String::new();
            for bridge in targets {
                let direction = if bridge.to_raw {
                    "raw"
                } else if bridge.replica.is_some() {
                    "direct"
                } else {
                    "image"
                };
                let _ = write!(
                    rows,
                    "{:x}:{:x}:{direction}:{}:{},",
                    bridge.image.surface.identity(),
                    bridge.image.geometry.backing.address(),
                    roles[&key(&bridge.image)],
                    bridge.mask.len(),
                );
            }
            frame_trace::event(
                PROVENANCE_EVENT,
                format_args!("edge=targets sample={sample} chunk={chunk} rows={rows}"),
            );
        }
    }
}
