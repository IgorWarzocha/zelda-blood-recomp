//! Bounded output-geometry candidates from the ordinary encoded operation pass.
//! Only accepted submissions between the neural writer and guest present enter
//! the epoch log, which joins against the exact acquired window surface.
use crate::{Device, Surface, WeakSurface, commands::Op, execute::Launch};
use ash::vk;
use std::{
    collections::VecDeque,
    sync::{Arc, OnceLock},
};
pub(crate) mod cuts;

const PROGRAM_LIMIT: usize = 24;
const EPOCH_LIMIT: usize = 48;

pub(crate) fn enabled() -> bool {
    static VALUE: OnceLock<bool> = OnceLock::new();
    *VALUE.get_or_init(|| std::env::var_os("ZELDA_NVN_SCENE_PIXELS").is_some_and(|v| v == "1"))
}

#[derive(Default)]
pub(crate) struct Writes {
    rows: VecDeque<Write>,
    omitted: usize,
}

struct Write {
    seq: usize,
    surface: WeakSurface,
    id: u64,
    kind: &'static str,
    data: Data,
    may_write: bool,
}

enum Data {
    None,
    Draw(Arc<Launch>, usize),
    Source(u64),
    Clear(String),
}

pub(crate) fn candidate(surface: &Surface, [w, h]: [u32; 2]) -> bool {
    let i = &surface.0.info;
    i.kind == vk::ImageType::TYPE_2D
        && i.samples == 1
        && i.extent[0] >= w
        && i.extent[1] >= h
        && matches!(
            surface.0.format,
            vk::Format::B10G11R11_UFLOAT_PACK32
                | vk::Format::R8G8B8A8_UNORM
                | vk::Format::R8G8B8A8_SRGB
                | vk::Format::B8G8R8A8_UNORM
                | vk::Format::B8G8R8A8_SRGB
                | vk::Format::A2B10G10R10_UNORM_PACK32
                | vk::Format::A2R10G10B10_UNORM_PACK32
        )
}

impl Writes {
    pub(super) fn record(&mut self, extent: [u32; 2], seq: usize, op: &Op) {
        let mut push = |s: &Surface, kind, may_write, data: Data| {
            if !candidate(s, extent) {
                return;
            }
            if self.rows.len() == PROGRAM_LIMIT {
                self.rows.pop_front();
                self.omitted += 1;
            }
            self.rows.push_back(Write {
                seq,
                surface: s.downgrade(),
                id: s.identity(),
                kind,
                data,
                may_write,
            });
        };
        match op {
            Op::Launch(launch) => {
                if let Some(draw) = launch.window_draw() {
                    for (slot, view) in draw.colors.iter().enumerate() {
                        if let Some(view) = view
                            && candidate(view.surface(), extent)
                        {
                            push(
                                view.surface(),
                                "draw",
                                launch.window_color_write(slot),
                                Data::Draw(launch.clone(), slot),
                            );
                        }
                    }
                }
                for material in launch.materials().iter() {
                    for surface in material.written_surfaces() {
                        push(surface, launch.kind(), true, Data::None);
                    }
                }
            }
            Op::Clear(c) if candidate(c.view.surface(), extent) => {
                push(
                    c.view.surface(),
                    "clear_attachment",
                    true,
                    Data::Clear(c.window_trace()),
                );
            }
            Op::ClearTexture(c) if candidate(&c.surface, extent) => {
                push(
                    &c.surface,
                    "clear_texture",
                    true,
                    Data::Clear(c.window_trace()),
                );
            }
            Op::CopyImage(c) => push(&c.dst, "copy_image", true, Data::Source(c.src.identity())),
            Op::TileTransfer(t) if t.to_image() => push(t.image(), "detile", true, Data::None),
            Op::Regions(r) if !r.read => push(&r.image, "copy_buffer_to_image", true, Data::None),
            Op::UploadImage(up) => push(&up.target, "upload_image", true, Data::None),
            Op::Image(copy) if copy.transfer != crate::surface::Transfer::Read => {
                push(&copy.surface, "image_upload", true, Data::None)
            }
            _ => {}
        }
    }
}

#[derive(Default)]
pub(crate) struct Trace {
    pub(crate) extent: Option<[u32; 2]>,
    active: Option<Active>,
}

struct Active {
    epoch: u64,
    canvas: WeakSurface,
    initial_writer: u64,
    latest_canvas: Option<(u64, usize, usize)>,
    rows: VecDeque<(WeakSurface, (u64, usize, usize), bool, String)>,
    gates: VecDeque<String>,
    omitted: usize,
    cuts: cuts::Accepted,
}

impl Trace {
    pub(crate) fn active(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn accepted(&mut self, value: u64, program: usize, writes: &Writes) {
        let Some(a) = &mut self.active else { return };
        a.omitted += writes.omitted;
        if writes.omitted != 0 {
            a.latest_canvas = None;
        }
        for row in &writes.rows {
            let is_canvas = row.surface == a.canvas;
            let detail = match &row.data {
                Data::None => String::new(),
                Data::Draw(launch, slot) => launch.window_trace(*slot, &a.canvas, a.latest_canvas),
                Data::Source(source) => format!(" source={source:#x}"),
                Data::Clear(text) => text.clone(),
            };
            if a.rows.len() == EPOCH_LIMIT {
                a.rows.pop_front();
                a.omitted += 1;
            }
            a.rows.push_back((row.surface.clone(), (value, program, row.seq), row.may_write, format!(
                "submit={value} program={program} op={} target={:#x} kind={} may_write={}{detail}",
                row.seq, row.id, row.kind, row.may_write,
            )));
            if is_canvas && row.may_write {
                a.latest_canvas = Some((value, program, row.seq));
            }
        }
    }
}

impl Device {
    pub(crate) fn enable_scene_window_trace(&mut self, extent: [u32; 2]) {
        if enabled() {
            self.window_trace.extent = Some(extent);
            self.preparation.set_window_extent(extent);
        }
    }

    pub fn scene_window_trace_candidate(&self, surface: &Surface) -> bool {
        self.window_trace
            .extent
            .is_some_and(|extent| candidate(surface, extent))
    }

    pub fn scene_window_trace_enabled(&self) -> bool {
        self.window_trace.extent.is_some()
    }

    pub fn begin_scene_window_trace(&mut self, epoch: u64, canvas: &Surface, writer: u64) {
        if self.window_trace.extent.is_none() {
            return;
        }
        self.window_trace.active = Some(Active {
            epoch,
            canvas: canvas.downgrade(),
            initial_writer: writer,
            latest_canvas: Some((writer, usize::MAX, usize::MAX)),
            rows: VecDeque::new(),
            gates: VecDeque::new(),
            omitted: 0,
            cuts: Default::default(),
        });
    }

    pub fn scene_window_gate(&mut self, enabled: bool, detail: impl std::fmt::Display) {
        if let Some(a) = &mut self.window_trace.active {
            if a.gates.len() == EPOCH_LIMIT {
                a.gates.pop_front();
                a.omitted += 1;
            }
            a.gates.push_back(format!("enabled={enabled} {detail}"));
        }
    }

    pub fn finish_scene_window_trace(
        &mut self,
        window: &Surface,
        samples: &mut crate::renderer::ScenePixelSamples,
    ) {
        let Some(a) = self.window_trace.active.take() else {
            return;
        };
        let writer = window.last_write_value();
        let mut last_window_write = None;
        let mut window_ops = 0;
        for (s, position, may_write, row) in a.rows {
            let target = if s.matches(window) {
                if may_write {
                    last_window_write = Some(position);
                }
                window_ops += 1;
                "window"
            } else if s == a.canvas {
                "canvas"
            } else {
                continue;
            };
            eprintln!("nvn.scene_window epoch={} {target} {row}", a.epoch);
        }
        for gate in a.gates {
            eprintln!("nvn.scene_window epoch={} gate {gate}", a.epoch);
        }
        let joined = last_window_write.is_some_and(|(value, _, _)| writer == Some(value));
        if joined && a.omitted == 0 {
            samples.fade = a.cuts.complete(window, last_window_write);
        }
        eprintln!(
            "nvn.scene_window epoch={} window={:#x} writer={writer:?} canvas_initial_writer={} window_ops={window_ops} writer_joined={joined} omitted={}; submit and binding evidence only, not pixel coverage",
            a.epoch,
            window.identity(),
            a.initial_writer,
            a.omitted,
        );
    }
}
