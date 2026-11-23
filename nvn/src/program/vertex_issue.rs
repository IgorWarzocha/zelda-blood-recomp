//! Bounded accepted draw counts, joined to existing installed pipeline evidence.
use super::{Op, Program};
use crate::Pipeline;
use std::{collections::BTreeMap, sync::OnceLock};

pub(crate) const EVENT: &str = "nvn_vertex_issue";
const MAX_OPS: usize = 4096;
const MAX_PIPELINES: usize = 128;

pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("ZELDA_VERTEX_ISSUE").as_deref() == Ok("1"))
}

pub(crate) fn accepted(batch: u64, programs: &[Program]) {
    let pid = std::process::id();
    let mut pipelines: BTreeMap<_, (&Pipeline, u32, u32)> = BTreeMap::new();
    let mut clipped = false;
    let ops = programs.iter().flat_map(|p| p.0.streams()).flat_map(|s| {
        let gated = s.gate.is_some();
        s.ops().map(move |op| (op, gated))
    });
    for (index, (op, gated)) in ops.enumerate() {
        if index == MAX_OPS {
            clipped = true;
            break;
        }
        let Op::Launch(launch) = op else { continue };
        let Some(draw) = launch.draw() else { continue };
        if matches!(
            &draw.args,
            crate::DrawArgs::Mesh { .. } | crate::DrawArgs::MeshIndirect { .. }
        ) {
            continue;
        }
        let (pipeline, _) = launch.probe_pipeline();
        if pipelines.len() == MAX_PIPELINES && !pipelines.contains_key(&pipeline.identity()) {
            clipped = true;
            continue;
        }
        let counts = pipelines
            .entry(pipeline.identity())
            .or_insert((pipeline, 0, 0));
        counts.1 += 1;
        counts.2 += u32::from(gated);
    }
    for (trace_id, (pipeline, issued, gated)) in pipelines {
        let mut identities = String::new();
        pipeline.append_shader_identities(&mut identities);
        platform::frame_trace::event(
            EVENT,
            format_args!(
                "pid={pid} batch={batch} trace_id={trace_id} issued={issued} gated={gated}{identities}"
            ),
        );
    }
    if clipped {
        platform::frame_trace::event(EVENT, format_args!("pid={pid} batch={batch} clipped=true"));
    }
}
