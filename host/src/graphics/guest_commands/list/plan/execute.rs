//! Run immutable projected steps and suspend only at an exact ordered cut.
use super::*;
use window::Window;

impl ExecutionPlan {
    pub(in crate::graphics::guest_commands::list) async fn execute(
        &self,
        list: u64,
        incoming: &Context,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
        retain: bool,
    ) -> Result<(Arc<Native>, Context), BootFault> {
        platform::frame_trace::event(
            "nvn_execution_plan",
            format_args!(
                "plan={} list={list} queue_identity={} reservation={} steps={} draws={} other_launches={} boundary_calls={} sample_operations={}",
                self as *const Self as usize,
                runtime.queue,
                runtime.reservation,
                self.steps.len(),
                self.draws,
                self.other_launches,
                self.boundary_calls,
                self.sample_operations,
            ),
        );
        let mut window = Window::new(retain);
        let shader_lead = runtime.shader_lead();
        let result = async {
            let lead_live = shader_lead.live();
            let mut previewed = if !lead_live
                && self
                    .local_analysis_ready
                    .load(std::sync::atomic::Ordering::Relaxed)
            {
                self.steps.len()
            } else {
                0
            };
            let mut plan_all_ready = !lead_live && previewed == 0;
            for (at, step) in self.steps.iter().enumerate() {
                if runtime.frozen() {
                    yield_owner().await;
                } else if at != 0 && at % 128 == 0 {
                    // Lend completed work before yielding the actor to
                    // another queue. Do not split a recording per draw or
                    // at every already-running stage head.
                    window.publish_demand(runtime, output)?;
                    yield_owner().await;
                }
                if at == previewed {
                    let end = (at + source_inputs::LOOKAHEAD_STEPS).min(self.steps.len());
                    let (stepped, ready) = source_inputs::nominate(
                        &self.steps[at..end],
                        incoming,
                        runtime,
                        &shader_lead,
                    );
                    previewed += stepped;
                    plan_all_ready &= ready;
                    if plan_all_ready
                        && previewed >= self.steps.len()
                        && self.self_contained_sources
                    {
                        self.local_analysis_ready
                            .store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                match step {
                    Step::Draw { draw, site, local } => {
                        let operands = LaunchOperands::new(local, incoming, runtime.values);
                        let sources = render::DrawSources::new(*draw, &operands);
                        let reference = runtime.device.scene_window_trace_enabled()
                            && reference_window(
                                if draw.topology.is_some() { sources.original(0) } else { operands.source(0) },
                                sources.original(1),
                            );
                        let boundary = scene_boundary(sources.original(1), runtime.scene_enabled);
                        if reference || !matches!(boundary, Ok(false)) {
                            window.advance(runtime, output, true).await?;
                        }
                        let boundary = boundary?;
                        if reference && operands.graphics().render_disabled() {
                            window.native.point(window.native.span.programs.len(), &Point::SceneWindowDisabled);
                        }
                        let condition = sources.condition;
                        source_inputs::join(sources.analysis(), &mut window, runtime, output).await?;
                        if let Err(error) = window.capture_draw(site, sources, &operands, condition, reference, runtime).await {
                            window.advance(runtime, output, true).await?;
                            return Err(error);
                        }
                        if reference || boundary {
                            window.advance(runtime, output, true).await?;
                        }
                    }
                    Step::Dispatch { dispatch, site, local } => {
                        let operands = LaunchOperands::new(local, incoming, runtime.values);
                        let boundary = scene_boundary(operands.source(5), runtime.scene_enabled);
                        if !matches!(boundary, Ok(false)) {
                            window.advance(runtime, output, true).await?;
                        }
                        let boundary = boundary?;
                        source_inputs::join(source_inputs::dispatch_inputs(&operands), &mut window, runtime, output).await?;
                        if let Err(error) = window.capture_dispatch(site, *dispatch, &operands, runtime).await {
                            window.advance(runtime, output, true).await?;
                            return Err(error);
                        }
                        if boundary {
                            window.advance(runtime, output, true).await?;
                        }
                    }
                    Step::Samples { destination } => {
                        let Some(samples) = runtime.samples.cloned() else {
                            window.advance(runtime, output, true).await?;
                            return Err(fault("NVN samples passed needs precise occlusion queries"));
                        };
                        window.samples(samples, destination.clone());
                    }
                    Step::Barrier { barrier, standalone } => window.barrier(*barrier, *standalone),
                    Step::Native(program) => {
                        window.advance(runtime, output, true).await?;
                        window.seal(runtime)?;
                        window.native.requirements.mappings(program.mapping_witnesses());
                        window.native.span.programs.push(program.clone());
                    }
                    Step::Point(Point::SetRenderCondition(test)) => window.condition(*test),
                    Step::Point(point) => {
                        if matches!(point, Point::Engine(engine) if window.native.engine == Some(*engine)) {
                            continue;
                        }
                        window.advance(runtime, output, true).await?;
                        window.seal(runtime)?;
                        window.native.point(window.native.span.programs.len(), point);
                    }
                    Step::StateBoundary { engine } => {
                        if window.native.engine != Some(*engine) {
                            window.advance(runtime, output, true).await?;
                            window.seal(runtime)?;
                            // Keep the caller's prefix and its failure ahead
                            // of the first real engine point in the child.
                            window.publish(output)?;
                            window.native.point(window.native.span.programs.len(), &Point::Engine(*engine));
                        }
                    }
                    Step::Call { list, patch } => {
                        window.advance(runtime, output, true).await?;
                        window.seal(runtime)?;
                        window.publish(output)?;
                        let context = incoming.applied(patch, runtime.values)?;
                        let (child, _) = Box::pin(list.realize_to(&context, runtime, output)).await?;
                        window.include_child(&child)?;
                    }
                    Step::Launch { source, index, local } => {
                        window.advance(runtime, output, true).await?;
                        window.seal(runtime)?;
                        let Part::Launch { operation, .. } = &source[*index] else {
                            unreachable!("compiled non-draw launch")
                        };
                        let operands = LaunchOperands::new(local, incoming, runtime.values);
                        runtime.run(|owner| encode_other(operation, &operands, owner, &mut window.native, &mut window.pending))?;
                        if window.pending.is_some() {
                            window.mark_unconditional();
                        }
                    }
                }
                window.advance(runtime, output, false).await?;
            }
            window.advance(runtime, output, true).await?;
            window.seal(runtime)?;
            window.publish(output)?;
            self.outgoing.apply(incoming, runtime.values)
        }.await;
        if result.is_err() {
            // Preserve the completed prefix before draining admitted suffix
            // jobs for accounting. Failed recording calls roll back their own
            // appended operations, so neither a driver patch nor a partial
            // draw escapes through this seal.
            let _ = window.seal(runtime).and_then(|()| window.publish(output));
            window.finish_unrecorded(runtime).await;
        }
        window.report(runtime.queue);
        result.map(|outgoing| (Arc::new(window.native), outgoing))
    }
}

fn scene_boundary(
    source: Option<&Arc<shader::native::Source>>,
    enabled: bool,
) -> Result<bool, BootFault> {
    if enabled {
        guest_shaders::scene_boundary(source)
    } else {
        Ok(false)
    }
}

fn reference_window(
    vertex: Option<&Arc<shader::native::Source>>,
    fragment: Option<&Arc<shader::native::Source>>,
) -> bool {
    [vertex, fragment]
        .into_iter()
        .zip(nvn::scene::FINAL_BLIT)
        .all(|(source, key)| source.is_some_and(|source| source.identity() == key))
}

// A projected clear keeps its original conditional failure and completion boundary.
fn encode_other(
    operation: &Launch,
    operands: &LaunchOperands<'_>,
    owner: &mut Realize<'_>,
    native: &mut Native,
    pending: &mut Option<nvn::Recording>,
) -> Result<(), BootFault> {
    let condition = if matches!(operation, Launch::Clear(_)) {
        operands
            .graphics()
            .render_mode()
            .and_then(|mode| mode.condition())
    } else {
        None
    };
    if let Some(test) = condition {
        native.flush(owner, pending)?;
        let mut body = Native::default();
        let mut recording = None;
        if let Err(error) = body
            .encode_projected(operation, operands, owner, &mut recording)
            .and_then(|()| body.flush(owner, &mut recording))
        {
            body = Native::default();
            body.unstable = true;
            body.point(0, &Point::Failure(Arc::new(error)));
        }
        native.requirements.contextual();
        native.point(
            native.span.programs.len(),
            &Point::Conditional {
                test,
                programs: body.span.programs.len(),
                points: body.span.points.len(),
                scene_window_reference: false,
                input_plan: None,
            },
        );
        native.append(&body)
    } else {
        native.encode_projected(operation, operands, owner, pending)
    }
}
