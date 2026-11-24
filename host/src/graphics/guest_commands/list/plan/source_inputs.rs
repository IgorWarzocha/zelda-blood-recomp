//! Immutable shader inputs only. No descriptor, guest byte, mapping, or
//! executable selection escapes the original ordered capture.
use super::*;
use crate::graphics::guest_commands::draw_args::Command;
use shader::native::Source;

pub(super) const LOOKAHEAD_STEPS: usize = 128;
const FRAGMENT_LEADS: usize = 12;

type Sources<'a> = [Option<&'a Arc<Source>>; 4];

pub(super) fn draw_inputs<'a>(draw: Draw, operands: &LaunchOperands<'a>) -> Sources<'a> {
    if draw.empty() || operands.graphics().render_enable() == Some(false) {
        return [None; 4];
    }
    if draw.topology.is_some() {
        [operands.source(0), operands.source(1), None, None]
    } else {
        [
            None,
            operands.source(1),
            (operands.graphics().geometry_mode() == Some(1))
                .then(|| operands.source(6))
                .flatten(),
            operands.source(7),
        ]
    }
}

pub(super) fn dispatch_inputs<'a>(operands: &LaunchOperands<'a>) -> Sources<'a> {
    [operands.source(5), None, None, None]
}

pub(super) fn nominate(
    steps: &[Step],
    incoming: &Context,
    runtime: &mut Realization<'_>,
    lead: &crate::graphics::guest_shaders::ShaderLead,
) -> usize {
    if !lead.live() {
        return nominate_inner(steps, incoming, runtime.values, lead, None);
    }
    let values = runtime.values;
    runtime.run(|owner| nominate_inner(steps, incoming, values, lead, Some(owner)))
}

fn nominate_inner(
    steps: &[Step],
    incoming: &Context,
    values: &BTreeMap<u64, u64>,
    lead: &crate::graphics::guest_shaders::ShaderLead,
    mut owner: Option<&mut Realize<'_>>,
) -> usize {
    let mut fragments = Vec::new();
    for (at, step) in steps.iter().enumerate() {
        let (sources, vertex) = match step {
            Step::Draw { draw, local, site } => {
                let operands = LaunchOperands::new(local, incoming, values);
                let sources = draw_inputs(*draw, &operands);
                if fragments.len() < FRAGMENT_LEADS
                    && let Some(fragment) = sources[1]
                    && let Some(owner) = owner.as_deref_mut()
                    && fragment.analysis_result_ready()
                    && (!owner.shaders.has_fragment_product(fragment)
                        || !site.knows_fragment(fragment))
                {
                    let launch = render::DrawTemplate::fragment_launch(*draw);
                    let key = (Arc::as_ptr(local), launch);
                    if !fragments.contains(&key) {
                        fragments.push(key);
                        site.preview_fragment(fragment, &operands, launch, owner);
                    }
                }
                let vertex = sources[0].map(|_| {
                    (
                        operands.graphics().attributes().unwrap_or_default(),
                        matches!(draw.command, Command::Indirect { .. }),
                    )
                });
                (sources, vertex)
            }
            Step::Dispatch { local, .. } => (
                dispatch_inputs(&LaunchOperands::new(local, incoming, values)),
                None,
            ),
            Step::Call { .. } => {
                // Child context is not materialized here. Resume the preview
                // at the caller's next step after the original call returns.
                return at + 1;
            }
            _ => continue,
        };
        for (stage, source) in sources.into_iter().enumerate() {
            let Some(source) = source else { continue };
            source.nominate_analysis();
            match (stage, vertex) {
                (0, Some((attributes, indirect))) => lead.vertex(source, attributes, indirect),
                (0, None) => lead.installed(source),
                _ => lead.source(source),
            }
        }
    }
    steps.len()
}

pub(super) async fn join(
    sources: Sources<'_>,
    window: &mut window::Window,
    runtime: &mut Realization<'_>,
    output: &mut Output<'_>,
) -> Result<(), BootFault> {
    if sources
        .iter()
        .flatten()
        .all(|source| source.analysis_result_ready())
    {
        return Ok(());
    }
    for source in sources.into_iter().flatten() {
        source.nominate_ordered_analysis();
    }
    // Source work has started. Let earlier original captures finish and
    // publish their actual prefix before an unresolved source parks this head.
    window.advance(runtime, output, true).await?;
    window.seal(runtime)?;
    window.publish(output)?;
    for source in sources.into_iter().flatten() {
        if source.analysis_result_ready() {
            continue;
        }
        let trace = super::super::super::prefix_trace::issue(runtime.queue);
        if trace {
            super::super::super::prefix_trace::event(format_args!(
                "edge=source-pending queue_identity={} reservation={} source={:02x?}",
                runtime.queue,
                runtime.reservation,
                source.identity()
            ));
        }
        source.wait_analysis().await;
        if trace {
            super::super::super::prefix_trace::event(format_args!(
                "edge=source-ready queue_identity={} reservation={} source={:02x?}",
                runtime.queue,
                runtime.reservation,
                source.identity()
            ));
        }
    }
    Ok(())
}
