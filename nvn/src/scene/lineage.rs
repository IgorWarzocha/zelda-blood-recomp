//! One selected epoch. Observe only original acceptance and publication cuts;
//! do not add a shader, readback, wait, or new byte authority.
use crate::{
    DescriptorValue, Device, Program, Surface, commands::Op, image_footprint::ImageFootprint,
};
use std::{
    ops::Range,
    sync::{Arc, Mutex},
};

const MAX_PRODUCTS: usize = 48;
const MAX_ROWS: usize = 1024;

/// Half-open identities from the actual backing incarnation. A CPU range is
/// present only with a proved affine mapping of the same physical bytes.
pub struct PostprocessRange {
    pub physical: Range<u64>,
    pub cpu: Option<Range<u64>>,
    pub generation: u64,
}

#[derive(Clone)]
pub struct PostprocessLineage(Arc<Mutex<Trace>>);

struct Trace {
    epoch: u64,
    watches: Vec<Watch>,
    rows: usize,
    omitted: usize,
}

struct Watch {
    name: &'static str,
    surface: Option<crate::WeakSurface>,
    ranges: Vec<PostprocessRange>,
}

impl Device {
    pub fn begin_postprocess_lineage(&mut self, epoch: u64) -> PostprocessLineage {
        let active = PostprocessLineage(Arc::new(Mutex::new(Trace {
            epoch,
            watches: Vec::new(),
            rows: 0,
            omitted: 0,
        })));
        eprintln!("nvn.scene_lineage epoch={epoch} begin");
        self.postprocess_lineage = Some(active.clone());
        active
    }

    pub fn postprocess_lineage(&self) -> Option<&PostprocessLineage> {
        self.postprocess_lineage.as_ref()
    }

    pub fn finish_postprocess_lineage(&mut self, window: &Surface, copy: u64) {
        if let Some(trace) = self.postprocess_lineage.take()
            && let Ok(trace) = trace.0.lock()
        {
            eprintln!(
                "nvn.scene_lineage epoch={} end window={:#x} last_write={:?} present_copy={copy} observed_complete={} rows={} omitted={}; accepted queue order, not displayed or shader coverage",
                trace.epoch,
                window.identity(),
                window.last_write_value(),
                self.observed_completion(),
                trace.rows,
                trace.omitted,
            );
        }
    }
}

impl PostprocessLineage {
    pub fn presented(&self, window: u64, writer: Option<u64>, frame: Option<u64>, outcome: &str) {
        if let Ok(trace) = self.0.lock() {
            eprintln!(
                "nvn.scene_lineage epoch={} window={window:#x} writer={writer:?} guest_frame={frame:?} outcome={outcome}",
                trace.epoch,
            );
        }
    }

    pub fn companion(&self, name: &'static str, program: &Program) {
        if let Ok(mut trace) = self.0.lock() {
            trace.row(format_args!(
                "companion={name} source={}",
                program.input_read_provenance().0
            ));
        }
    }

    pub fn watch_private(&self, name: &'static str, slice: &crate::PhysicalSlice) {
        let start = slice.address();
        self.watch(
            name,
            None,
            vec![PostprocessRange {
                physical: start..start + slice.size(),
                cpu: None,
                generation: 0,
            }],
        );
    }

    pub fn watch(
        &self,
        name: &'static str,
        surface: Option<&Surface>,
        ranges: Vec<PostprocessRange>,
    ) {
        let Ok(mut trace) = self.0.lock() else { return };
        let backed: usize = trace
            .watches
            .iter()
            .map(|watch| watch.ranges.len().max(1))
            .sum();
        if backed.saturating_add(ranges.len().max(1)) > MAX_PRODUCTS {
            trace.omitted += 1;
            return;
        }
        let epoch = trace.epoch;
        let image = surface.map(Surface::identity);
        let format = surface.map(|surface| surface.0.info.format);
        let extent = surface.map(|surface| surface.0.info.extent);
        for range in &ranges {
            eprintln!(
                "nvn.scene_lineage epoch={epoch} product={name} image={image:x?} format={format:?} extent={extent:?} backing={:x?} cpu={:x?} generation={}",
                range.physical, range.cpu, range.generation,
            );
        }
        if ranges.is_empty() {
            eprintln!(
                "nvn.scene_lineage epoch={epoch} product={name} image={image:x?} format={format:?} extent={extent:?} no_backing_receipt=true"
            );
        }
        trace.watches.push(Watch {
            name,
            surface: surface.map(Surface::downgrade),
            ranges,
        });
    }

    pub fn cpu_publish(&self, range: &Range<u64>) {
        let Ok(mut trace) = self.0.lock() else { return };
        trace.touch(range, true, format_args!("cpu_commit={range:x?}"));
    }

    pub fn image_alias(
        &self,
        source: u64,
        op: usize,
        surface: &Surface,
        ranges: &[Range<u64>],
        read: bool,
        write: bool,
    ) {
        let Ok(mut trace) = self.0.lock() else { return };
        for i in 0..trace.watches.len() {
            let watch = &trace.watches[i];
            if watch
                .surface
                .as_ref()
                .is_some_and(|same| same.matches(surface))
            {
                // Same-image accesses are recorded from accepted native ops.
                continue;
            }
            for j in 0..watch.ranges.len() {
                let watch = &trace.watches[i];
                let backing = &watch.ranges[j];
                let mut overlaps = ranges.iter().filter_map(|range| {
                    let span = backing.physical.start.max(range.start)
                        ..backing.physical.end.min(range.end);
                    (span.start < span.end).then_some(span)
                });
                if let Some(first) = overlaps.next() {
                    let first_byte = first.start;
                    let (runs, bytes) = overlaps
                        .fold((1, first.end - first_byte), |(count, bytes), span| {
                            (count + 1, bytes + span.end - span.start)
                        });
                    let (name, generation) = (watch.name, backing.generation);
                    trace.row(format_args!("alias_selection source={source} op={op} image={:#x} format={:?} extent={:?} read={read} write={write} product={name} generation={generation} first={first_byte:#x} runs={runs} bytes={bytes}", surface.identity(), surface.0.info.format, surface.0.info.extent));
                }
            }
        }
    }

    pub(crate) fn accepted(&self, batch: u64, programs: &[Program]) {
        let Ok(mut trace) = self.0.lock() else { return };
        for (slot, program) in programs.iter().enumerate() {
            program.scene_lineage_operations(|source, op, command, gated| {
                let at = format!("batch={batch} slot={slot} source={source} linked_op={op} gated={gated}");
                if matches!(command, Op::Timestamp(_) | Op::SampleBoundary(..) | Op::SampleReport(..)
                    | Op::Compare(_) | Op::EventSignal(_) | Op::Barrier(_))
                {
                    trace.row(format_args!("{at} cut={}", kind(command)));
                }
                crate::program::visit_scene_buffer_uses(command, |span, scope| {
                    let start = span.buffer.address + span.offset;
                    trace.touch(&(start..start + span.len), false,
                        format_args!("{at} {} stages={:?} access={:?} write={}", kind(command), scope.stages, scope.access, scope.write));
                });
                if let Op::HostRaw(spans) = command {
                    for span in spans {
                        let start = span.buffer.address + span.offset;
                        trace.touch(&(start..start + span.len), false, format_args!("{at} host_raw_release"));
                    }
                }
                if let Op::Launch(launch) = command {
                    let mut matched = false;
                    for descriptor in launch.materials().iter().flatten().flat_map(|m| m.diagnostic_descriptors()) {
                        let view = match &descriptor.value {
                            DescriptorValue::Texture(view)
                            | DescriptorValue::OrderedSampled(view)
                            | DescriptorValue::Combined(view, _) => view,
                            _ => continue,
                        };
                        if trace.watches.iter().any(|watch| watch.surface.as_ref()
                            .is_some_and(|surface| surface.matches(view.surface())))
                        {
                            matched = true;
                            trace.row(format_args!("{at} binding={} element={} image={:#x} view_format={:?} usage={:?} levels={:?} layers={:?} write={}",
                                descriptor.binding, descriptor.element, view.surface().identity(), view.info().format,
                                view.info().usage, view.info().levels, view.info().layers, descriptor.write));
                        }
                    }
                    if matched {
                        trace.row(format_args!("{at} executable {}", launch.diagnostic()));
                    }
                }
                let mut images = ImageFootprint::default();
                images.op(command);
                for use_ in images.finish().iter().chain(
                    match command {
                        Op::Launch(launch) => Some(launch.materials()),
                        _ => None,
                    }.into_iter().flat_map(|materials| materials.iter().flatten())
                    .flat_map(|material| material.texture_accesses()),
                ) {
                    let id = use_.surface.identity();
                    let region = use_.region;
                    for index in 0..trace.watches.len() {
                        let watch = &trace.watches[index];
                        if watch.surface.as_ref().is_some_and(|s| s.matches(&use_.surface)) {
                            let name = watch.name;
                            let clear = match command {
                                Op::ClearTexture(clear) => clear.window_trace(),
                                _ => String::new(),
                            };
                            trace.row(format_args!(
                                "{at} {} product={name} image={id:#x} format={:?} level={} layer={} offset={:?} extent={:?} read={} write={} overwrite={}{clear}",
                                kind(command), use_.surface.0.info.format, region.level, region.layer, region.offset, region.extent,
                                use_.read, use_.write, use_.overwrite,
                            ));
                        }
                    }
                }
            });
        }
    }
}

impl Trace {
    fn row(&mut self, detail: std::fmt::Arguments<'_>) {
        if self.rows == MAX_ROWS {
            self.omitted += 1;
            return;
        }
        self.rows += 1;
        eprintln!("nvn.scene_lineage epoch={} {detail}", self.epoch);
    }

    fn touch(&mut self, span: &Range<u64>, cpu: bool, detail: std::fmt::Arguments<'_>) {
        for i in 0..self.watches.len() {
            let watch = &self.watches[i];
            for j in 0..watch.ranges.len() {
                let watch = &self.watches[i];
                let backing = &watch.ranges[j];
                let Some(target) = (if cpu {
                    backing.cpu.as_ref()
                } else {
                    Some(&backing.physical)
                }) else {
                    continue;
                };
                let range = target.start.max(span.start)..target.end.min(span.end);
                if range.start < range.end {
                    let (name, generation) = (watch.name, backing.generation);
                    self.row(format_args!(
                        "{detail} product={name} observed={range:x?} generation={generation}"
                    ));
                }
            }
        }
    }
}

fn kind(op: &Op) -> &'static str {
    match op {
        Op::Launch(launch) => launch.kind(),
        Op::TileTransfer(t) if t.to_image() => "detile_alias",
        Op::TileTransfer(_) => "retile_alias",
        Op::CopyImage(_) => "copy_image",
        Op::Clear(_) | Op::ClearTexture(_) => "clear",
        Op::Copy { .. } => "copy",
        Op::CopyRegions(_) => "copy_regions",
        Op::Fill { .. } => "fill",
        Op::Scene(_) => "scene",
        Op::Barrier(_) => "barrier",
        Op::Timestamp(_) => "timestamp",
        Op::SampleBoundary(..) | Op::SampleReport(..) => "query",
        Op::Compare(_) => "predicate",
        Op::EventSignal(_) => "event",
        _ => "other",
    }
}
