//! One armed guest epoch of native writer lineage, joined at the actual scene origin.
use crate::{Device, PhysicalSlice, Program, Surface, WeakSurface, commands::Op};
use ash::vk;
use std::{collections::HashSet, fmt::Write};
mod foliage;
mod projection;

const MAX_OPS: usize = 65_536;
const MAX_IMAGES_PER_OP: usize = 128;

pub(crate) struct Trace {
    epoch: u64,
    scanned: usize,
    clipped: usize,
    rows: Vec<Row>,
    origin: Option<Origin>,
    projection: projection::Projection,
    foliage: Option<foliage::Trace>,
}

struct Origin {
    hdr: Image,
    depth: Image,
    hdr_writer: Option<u64>,
    depth_writer: Option<u64>,
    cut: usize,
}

struct Row {
    at: (u64, usize, usize),
    writes: Vec<Image>,
    reads: Vec<Image>,
    detail: String,
}

struct Image {
    incarnation: WeakSurface,
    id: u64,
    format: vk::Format,
    extent: [u32; 3],
}

impl Image {
    fn new(s: &Surface) -> Self {
        Self {
            incarnation: s.downgrade(),
            id: s.identity(),
            format: s.0.format,
            extent: s.0.info.extent,
        }
    }
}

impl Trace {
    pub(crate) fn accepted(&mut self, value: u64, programs: &[Program]) {
        for (program, source) in programs.iter().enumerate() {
            let mut previous_launch = None;
            let actions = source
                .0
                .streams()
                .flat_map(|stream| stream.ops().map(move |op| (op, stream.gate.is_some())));
            for (op, (action, gated)) in actions.enumerate() {
                if self.scanned == MAX_OPS {
                    self.clipped += 1;
                    return;
                }
                self.scanned += 1;
                let at = (value, program, op);
                if let Op::Scene(scene) = action
                    && let Some((bank, slot, previous, reset)) = scene.camera_origin(self.epoch)
                {
                    self.projection.camera(
                        at,
                        bank,
                        slot,
                        previous,
                        reset,
                        (
                            source.0.encoding().ok().map(|e| e.command_count()),
                            programs.len() - program - 1,
                        ),
                    );
                }
                self.projection.note(at, action, gated);
                if let Some(foliage) = &mut self.foliage {
                    foliage.note(at, source, action, &mut previous_launch);
                }
                let mut r = Row {
                    at,
                    writes: Vec::new(),
                    reads: Vec::new(),
                    detail: String::new(),
                };
                match action {
                    Op::Launch(l) => {
                        for u in l.image_uses() {
                            if r.writes.len() + r.reads.len() >= MAX_IMAGES_PER_OP {
                                self.clipped += 1;
                                break;
                            }
                            if u.writes() {
                                r.writes.push(Image::new(&u.surface));
                            }
                            if u.access.intersects(
                                vk::AccessFlags2::SHADER_READ
                                    | vk::AccessFlags2::SHADER_SAMPLED_READ
                                    | vk::AccessFlags2::SHADER_STORAGE_READ
                                    | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ
                                    | vk::AccessFlags2::COLOR_ATTACHMENT_READ,
                            ) {
                                r.reads.push(Image::new(&u.surface));
                            }
                        }
                        if r.writes.is_empty() {
                            continue;
                        }
                        let (pipeline, groups) = l.probe_pipeline();
                        write!(
                            r.detail,
                            "{} pipeline={:#x} groups={groups:?}",
                            l.kind(),
                            pipeline.identity()
                        )
                        .unwrap();
                        if let Some(draw) = l.draw() {
                            write!(
                                r.detail,
                                " viewport={:?} scissor={:?} depth={:?} colors={:?}",
                                draw.viewport,
                                draw.scissor,
                                draw.depth.as_ref().map(|v| v.surface().identity()),
                                draw.colors
                                    .iter()
                                    .map(|v| v.as_ref().map(|v| v.surface().identity()))
                                    .collect::<Vec<_>>()
                            )
                            .unwrap();
                            if let Some(d) = &draw.diagnostics {
                                for (stage, source) in
                                    ["geometry_path", "fs"].into_iter().zip(&d.sources)
                                {
                                    write!(r.detail, " {stage}=").unwrap();
                                    for byte in source {
                                        write!(r.detail, "{byte:02x}").unwrap();
                                    }
                                }
                                write!(r.detail, " native_c3={:?}", d.world_c3).unwrap();
                            }
                        }
                    }
                    Op::CopyImage(c) => {
                        r.reads.push(Image::new(&c.src));
                        r.writes.push(Image::new(&c.dst));
                        r.detail.push_str("copy_image");
                    }
                    Op::Clear(c) => {
                        r.writes.push(Image::new(c.view.surface()));
                        r.detail.push_str("clear_attachment");
                    }
                    Op::ClearTexture(c) => {
                        r.writes.push(Image::new(&c.surface));
                        r.detail.push_str("clear_texture");
                    }
                    Op::TileTransfer(t) if t.to_image() => {
                        r.writes.push(Image::new(t.image()));
                        r.detail.push_str("detile/raw_boundary");
                    }
                    Op::Regions(x) if !x.read => {
                        r.writes.push(Image::new(&x.image));
                        r.detail.push_str("copy_from_buffer/raw_boundary");
                    }
                    Op::Image(c) if c.transfer != crate::surface::Transfer::Read => {
                        r.writes.push(Image::new(&c.surface));
                        r.detail.push_str("image_upload/raw_boundary");
                    }
                    _ => continue,
                }
                self.rows.push(r);
            }
        }
    }

    fn finish(self, origin: Origin, hdr: &Surface) -> String {
        // Keep older writers conservatively: stores can cover only part of a
        // surface. Discover source incarnations only before their consumers.
        // Every Row keeps a Weak, so the corresponding allocation identity
        // cannot be reused within this trace even if the image is destroyed.
        let mut need = HashSet::from([origin.hdr.id]);
        let mut selected = Vec::new();
        for (i, row) in self.rows.iter().enumerate().rev() {
            if i + 1 == origin.cut {
                need.insert(origin.depth.id);
            }
            if row.writes.iter().any(|x| need.contains(&x.id)) {
                need.extend(row.reads.iter().map(|read| read.id));
                selected.push((i, row));
            }
        }
        let mut out = format!(
            "epoch={} hdr={:#x} hdr_at_origin={:?} hdr_at_resolve={:?} depth={:#x} depth_at_origin={:?} origin_cut={} scanned={} clipped={} selected={}\n\
             Accepted native effects, not predicate outcomes or proof of full pixel coverage. Raw boundaries are not traced through buffers. C3 rows are the actual admitted physical bank, not a claim that it forms gl_Position.\n",
            self.epoch,
            origin.hdr.id,
            origin.hdr_writer,
            hdr.last_write_value(),
            origin.depth.id,
            origin.depth_writer,
            origin.cut,
            self.scanned,
            self.clipped,
            selected.len(),
        );
        self.projection.report(&mut out);
        if let Some(foliage) = self.foliage {
            foliage.report(&mut out);
        }
        for (index, row) in selected.into_iter().rev() {
            let cut = if index < origin.cut {
                "before_origin"
            } else {
                "after_origin"
            };
            write!(out, "{:?} {cut} {}", row.at, row.detail).unwrap();
            for (key, list) in [("write", &row.writes), ("read", &row.reads)] {
                for image in list {
                    write!(
                        out,
                        " {key}={:#x}:{:?}:{:?}",
                        image.id, image.format, image.extent
                    )
                    .unwrap();
                }
            }
            out.push('\n');
        }
        out
    }
}

impl Device {
    pub fn end_scene_world_trace(&mut self) {
        self.world_trace = None;
    }

    pub fn begin_scene_world_trace(&mut self, epoch: u64) {
        self.world_trace = Some(Box::new(Trace {
            epoch,
            scanned: 0,
            clipped: 0,
            rows: Vec::new(),
            origin: None,
            projection: Default::default(),
            foliage: crate::DispatchTarget::Pass13.armed().then(Default::default),
        }));
    }

    pub fn mark_scene_world_origin(&mut self, epoch: u64, hdr: &Surface, depth: &Surface) {
        if let Some(trace) = &mut self.world_trace
            && trace.epoch == epoch
        {
            trace.origin = Some(Origin {
                hdr: Image::new(hdr),
                depth: Image::new(depth),
                hdr_writer: hdr.last_write_value(),
                depth_writer: depth.last_write_value(),
                cut: trace.rows.len(),
            });
        }
    }

    pub fn mark_scene_projection_source(
        &mut self,
        epoch: u64,
        label: &'static str,
        bank: &PhysicalSlice,
        cpu_watch_base: impl FnOnce() -> Option<u64>,
    ) {
        if let Some(trace) = &mut self.world_trace
            && trace.epoch == epoch
        {
            trace.projection.cut(label, bank, cpu_watch_base());
        }
    }

    pub fn finish_scene_world_trace(&mut self, epoch: u64, hdr: &Surface) -> Option<String> {
        let mut trace = self.world_trace.take()?;
        let origin = trace.origin.take()?;
        (trace.epoch == epoch && origin.hdr.incarnation.matches(hdr))
            .then(|| trace.finish(origin, hdr))
    }
}
