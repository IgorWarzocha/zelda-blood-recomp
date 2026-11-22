//! Run the compiled control/effect order; dynamic draws use operand projections.
use super::*;
use window::Window;

impl ExecutionPlan {
    pub(in crate::graphics::guest_commands::list) fn execute(
        &self,
        incoming: &Context,
        owner: &mut Realize<'_>,
        output: &mut Output<'_>,
    ) -> Result<(Arc<Native>, Context), BootFault> {
        platform::frame_trace::event(
            "nvn_execution_plan",
            format_args!(
                "plan={} steps={} draws={} other_launches={} boundary_calls={} sample_operations={}",
                self as *const Self as usize,
                self.steps.len(),
                self.draws,
                self.other_launches,
                self.boundary_calls,
                self.sample_operations,
            ),
        );
        let mut native = Native::default();
        let mut pending = None;
        let mut cursor = Cursor::default();
        let mut window = Window::default();
        let result = (|| {
            for step in &self.steps {
                if pending
                    .as_ref()
                    .is_some_and(|r: &nvn::Recording| r.native_commands() >= 128)
                {
                    native.flush(owner, &mut pending)?;
                    output.ready(&native, &mut cursor, owner)?;
                }
                match step {
                    Step::Inputs(addresses) => {
                        if !addresses
                            .iter()
                            .all(|address| owner.values.contains_key(address))
                        {
                            window.drain(owner, &mut native, &mut pending, output, &mut cursor)?;
                            return Err(fault("missing submit-time NVN handle"));
                        }
                    }
                    Step::Draw { draw, site, local } => {
                        let operands = LaunchOperands::new(local, incoming, owner.values);
                        let reference = owner.device.scene_window_trace_enabled()
                            && reference_window(&operands);
                        if reference {
                            window.drain(owner, &mut native, &mut pending, output, &mut cursor)?;
                        }
                        if reference && operands.graphics().render_enable() == Some(false) {
                            native.point(native.programs.len(), &Point::SceneWindowDisabled);
                        }
                        let condition = operands.graphics().condition().flatten().filter(|_| {
                            operands.graphics().render_enable() != Some(false) && !draw.empty()
                        });
                        let boundary = if owner.scene_enabled {
                            match guest_shaders::scene_boundary(operands.source(1)) {
                                Ok(boundary) => boundary,
                                Err(error) => {
                                    window.drain(
                                        owner,
                                        &mut native,
                                        &mut pending,
                                        output,
                                        &mut cursor,
                                    )?;
                                    return Err(error);
                                }
                            }
                        } else {
                            false
                        };
                        if reference || boundary || condition.is_some() {
                            window.drain(owner, &mut native, &mut pending, output, &mut cursor)?;
                        }
                        if let Some(test) = condition {
                            native.flush(owner, &mut pending)?;
                            let body = conditional(*draw, site, &operands, owner);
                            native.requirements.contextual();
                            native.point(
                                native.programs.len(),
                                &Point::Conditional {
                                    test,
                                    programs: body.programs.len(),
                                    points: body.points.len(),
                                    scene_window_reference: reference,
                                },
                            );
                            native.append(&body)?;
                        } else {
                            let result = window.capture(
                                site,
                                *draw,
                                &operands,
                                owner,
                                &mut native,
                                &mut pending,
                                output,
                                &mut cursor,
                            );
                            if let Err(error) = result {
                                // Complete the earlier captured prefix first. Its
                                // packet failure still precedes this capture failure.
                                window.drain(
                                    owner,
                                    &mut native,
                                    &mut pending,
                                    output,
                                    &mut cursor,
                                )?;
                                return Err(error);
                            }
                            if reference || boundary {
                                window.drain(
                                    owner,
                                    &mut native,
                                    &mut pending,
                                    output,
                                    &mut cursor,
                                )?;
                            }
                        }
                    }
                    Step::Dispatch {
                        dispatch,
                        site,
                        local,
                    } => {
                        window.drain(owner, &mut native, &mut pending, output, &mut cursor)?;
                        let operands = LaunchOperands::new(local, incoming, owner.values);
                        native.requirements.contextual();
                        let recording =
                            pending.get_or_insert_with(|| owner.device.begin_recording());
                        let marker = site.encode(
                            *dispatch,
                            &operands,
                            owner.shaders,
                            owner.resources,
                            owner.device,
                            recording,
                            &mut native.requirements,
                            owner.scene_enabled,
                            owner.recording_pool,
                        )?;
                        if let Some(marker) = marker {
                            native.flush(owner, &mut pending)?;
                            native.point(native.programs.len(), &Point::Scene(marker));
                        }
                    }
                    Step::Samples { destination } => {
                        window.samples(
                            destination.as_ref(),
                            owner,
                            &mut native,
                            &mut pending,
                            output,
                            &mut cursor,
                        )?;
                    }
                    Step::Barrier {
                        barrier,
                        standalone,
                    } => {
                        if window.barrier(
                            *barrier,
                            *standalone,
                            owner,
                            &mut native,
                            &mut pending,
                            output,
                            &mut cursor,
                        )? {
                            continue;
                        }
                        if pending.is_none() && *standalone {
                            native.programs.push(
                                owner
                                    .device
                                    .barrier_program_scoped(*barrier)
                                    .map_err(fault)?,
                            );
                        } else {
                            pending
                                .get_or_insert_with(|| owner.device.begin_recording())
                                .barrier_scoped(*barrier);
                        }
                    }
                    Step::Native(program) => {
                        window.drain(owner, &mut native, &mut pending, output, &mut cursor)?;
                        native.flush(owner, &mut pending)?;
                        native.requirements.mappings(program.mapping_witnesses());
                        native.programs.push(program.clone());
                    }
                    Step::Point(point) => {
                        if matches!(point, Point::Engine(engine) if native.engine == Some(*engine))
                        {
                            continue;
                        }
                        window.drain(owner, &mut native, &mut pending, output, &mut cursor)?;
                        native.flush(owner, &mut pending)?;
                        native.point(native.programs.len(), point);
                    }
                    Step::StateBoundary { engine } => {
                        if engine.is_some_and(|engine| native.engine != Some(engine)) {
                            window.drain(owner, &mut native, &mut pending, output, &mut cursor)?;
                            native.flush(owner, &mut pending)?;
                            output.drain(&native, &mut cursor, owner)?;
                        }
                    }
                    Step::Call { list, local } => {
                        window.drain(owner, &mut native, &mut pending, output, &mut cursor)?;
                        native.flush(owner, &mut pending)?;
                        output.drain(&native, &mut cursor, owner)?;
                        let context = local.materialize(incoming, owner.values)?;
                        let (child, _) = list.realize_to(&context, owner, output)?;
                        native.append(&child)?;
                        if output.enabled() {
                            cursor.advance(&native);
                        }
                    }
                    Step::Launch {
                        source,
                        index,
                        local,
                    } => {
                        window.drain(owner, &mut native, &mut pending, output, &mut cursor)?;
                        let Part::Launch { operation, .. } = &source[*index] else {
                            unreachable!("compiled non-draw launch")
                        };
                        let operands = LaunchOperands::new(local, incoming, owner.values);
                        encode_other(operation, &operands, owner, &mut native, &mut pending)?;
                    }
                }
                output.ready(&native, &mut cursor, owner)?;
            }
            window.drain(owner, &mut native, &mut pending, output, &mut cursor)?;
            native.flush(owner, &mut pending)?;
            output.drain(&native, &mut cursor, owner)?;
            let outgoing = self.outgoing.apply(incoming, owner.values)?;
            Ok((Arc::new(native), outgoing))
        })();
        if result.is_err() {
            // A seal, publication or later capture can fail outside Window's
            // own consumer. Finish every admitted suffix job without recording
            // it, and retain the original ordered failure.
            window.finish_unrecorded(owner);
        }
        result
    }
}

fn conditional(
    draw: Draw,
    site: &render::DrawTemplate,
    operands: &LaunchOperands<'_>,
    owner: &mut Realize<'_>,
) -> Native {
    let mut body = Native::default();
    let mut pending = None;
    let mut window = Window::default();
    let mut cursor = Cursor::default();
    let mut output = Output::disabled();
    if let Err(error) = window
        .capture(
            site,
            draw,
            operands,
            owner,
            &mut body,
            &mut pending,
            &mut output,
            &mut cursor,
        )
        .and_then(|()| window.drain(owner, &mut body, &mut pending, &mut output, &mut cursor))
        .and_then(|()| body.flush(owner, &mut pending))
    {
        body = Native::default();
        body.unstable = true;
        body.point(0, &Point::Failure(Arc::new(error)));
    }
    body
}

fn reference_window(operands: &LaunchOperands<'_>) -> bool {
    nvn::scene::FINAL_BLIT
        .into_iter()
        .enumerate()
        .all(|(slot, key)| {
            operands
                .source(slot)
                .is_some_and(|source| source.identity() == key)
        })
}

// A projected clear keeps its original conditional failure and completion boundary.
fn encode_other(
    operation: &Launch,
    operands: &LaunchOperands<'_>,
    owner: &mut Realize<'_>,
    native: &mut Native,
    pending: &mut Option<nvn::Recording>,
) -> Result<(), BootFault> {
    let condition = operands.graphics().condition().flatten().filter(|_| {
        operands.graphics().render_enable() != Some(false) && matches!(operation, Launch::Clear(_))
    });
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
            native.programs.len(),
            &Point::Conditional {
                test,
                programs: body.programs.len(),
                points: body.points.len(),
                scene_window_reference: false,
            },
        );
        native.append(&body)
    } else {
        native.encode_projected(operation, operands, owner, pending)
    }
}
