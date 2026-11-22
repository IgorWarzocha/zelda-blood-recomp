//! Stream contextual launches into their owning recording. Called draw leaves use
//! the caller's retained variant and exact operation positions, not a second primary.
use super::*;

impl List {
    pub(super) fn encode_parts(
        &self,
        incoming: &Context,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
        output: &mut Output<'_>,
        cursor: &mut Cursor,
        draws: &mut draws::Draws,
    ) -> Result<(), BootFault> {
        let mut resolved = HashMap::new();
        let mut resolve = |prefix: &Context| -> Result<Context, BootFault> {
            use std::collections::hash_map::Entry;
            Ok(match resolved.entry(prefix.identity()) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(incoming.applied(prefix, owner.values)?),
            }
            .clone())
        };
        let mut parts = self.parts.iter().peekable();
        while let Some(part) = parts.next() {
            if pending.as_ref().is_some_and(|r| r.native_commands() >= 128) {
                // A long straight-line list must expose completed recording work,
                // including direct launches that do not pass through CallCommands.
                native.flush(owner, pending)?;
                output.ready(native, cursor, owner)?;
            }
            match part {
                Part::Barrier(barrier) => {
                    let standalone =
                        !matches!(parts.peek(), Some(Part::Launch { .. } | Part::Barrier(_)));
                    if draws
                        .barrier(*barrier, standalone, owner, native, pending, output, cursor)?
                    {
                        continue;
                    }
                    if pending.is_none() && standalone {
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
                Part::Native(program) => {
                    draws.drain(owner, native, pending, output, cursor)?;
                    native.flush(owner, pending)?;
                    native.requirements.mappings(program.mapping_witnesses());
                    native.programs.push(program.clone());
                }
                Part::Point(point) => {
                    if matches!(point, Point::Engine(engine) if native.engine == Some(*engine)) {
                        continue;
                    }
                    draws.drain(owner, native, pending, output, cursor)?;
                    native.flush(owner, pending)?;
                    native.point(native.programs.len(), point);
                }
                Part::Call { list, prefix } => {
                    // A sealed straight-line call tree introduces no observation
                    // boundary. Its own points and the recording limit still drain
                    // at their original positions.
                    if list.inline_launches {
                        let context = match resolve(prefix) {
                            Ok(context) => context,
                            Err(error) => {
                                draws.drain(owner, native, pending, output, cursor)?;
                                return Err(error);
                            }
                        };
                        list.encode_parts(&context, owner, native, pending, output, cursor, draws)?;
                        continue;
                    }
                    // A scalar state call with no engine transition does not
                    // consume a pending draw's inputs. Each draw already owns its
                    // resolved context; preserve both capture and recording windows.
                    let transition = !list
                        .state_only
                        .is_some_and(|engine| engine.is_none() || engine == native.engine);
                    if transition {
                        draws.drain(owner, native, pending, output, cursor)?;
                        native.flush(owner, pending)?;
                        output.drain(native, cursor, owner)?;
                    }
                    let context = match resolve(prefix) {
                        Ok(context) => context,
                        Err(error) => {
                            draws.drain(owner, native, pending, output, cursor)?;
                            return Err(error);
                        }
                    };
                    let child = if transition {
                        list.realize_to(&context, owner, output)
                    } else {
                        // Keep the original outgoing symbolic-binding validation.
                        list.realize_to(&context, owner, &mut Output::disabled())
                    };
                    let (child, _) = match child {
                        Ok(child) => child,
                        Err(error) => {
                            draws.drain(owner, native, pending, output, cursor)?;
                            return Err(error);
                        }
                    };
                    native.append(&child)?;
                    if transition && output.enabled() {
                        cursor.advance(native);
                    }
                }
                Part::Launch {
                    operation, prefix, ..
                } => {
                    let context = match resolve(prefix) {
                        Ok(context) => context,
                        Err(error) => {
                            draws.drain(owner, native, pending, output, cursor)?;
                            return Err(error);
                        }
                    };
                    let context = &context;
                    let scene_window_reference = owner.device.scene_window_trace_enabled()
                        && matches!(operation, Launch::Draw(_))
                        && reference_window_stages(context);
                    if scene_window_reference {
                        draws.drain(owner, native, pending, output, cursor)?;
                    }
                    if scene_window_reference && context.graphics.render_enable == Some(false) {
                        native.point(native.programs.len(), &Point::SceneWindowDisabled);
                    }
                    let condition = context.graphics.condition.flatten().filter(|_| {
                        context.graphics.render_enable != Some(false)
                            && match operation {
                                Launch::Draw(d) => !d.empty(),
                                Launch::Clear(_) => true,
                                _ => false,
                            }
                    });
                    let scene_boundary =
                        if owner.scene_enabled && matches!(operation, Launch::Draw(_)) {
                            match guest_shaders::scene_boundary(
                                context.registers.stages[1].source.as_ref(),
                            ) {
                                Ok(boundary) => boundary,
                                Err(error) => {
                                    draws.drain(owner, native, pending, output, cursor)?;
                                    return Err(error);
                                }
                            }
                        } else {
                            false
                        };
                    let batchable = condition.is_none()
                        && matches!(operation, Launch::Draw(_))
                        && !scene_window_reference
                        && !scene_boundary;
                    if batchable {
                        let Launch::Draw(draw) = operation else {
                            unreachable!()
                        };
                        draws.push(*draw, context, owner, native, pending, output, cursor)?;
                        continue;
                    }
                    draws.drain(owner, native, pending, output, cursor)?;
                    if let Some(test) = condition {
                        native.flush(owner, pending)?;
                        let mut body = Native::default();
                        let mut draw = None;
                        if let Err(error) = body
                            .encode(operation, context, owner, &mut draw)
                            .and_then(|()| body.flush(owner, &mut draw))
                        {
                            // A disabled draw does not consume its inputs. Raise the
                            // preparation failure only on entry to this branch.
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
                                scene_window_reference,
                            },
                        );
                        native.append(&body)?;
                    } else {
                        native.encode(operation, context, owner, pending)?;
                    }
                }
            }
            output.ready(native, cursor, owner)?;
        }
        Ok(())
    }
}

// Checked C frame 1760 pass 1160: the reference's final canvas copy draw.
// This labels predicate diagnostics only, never selects or enables a draw.
fn reference_window_stages(context: &Context) -> bool {
    nvn::scene::FINAL_BLIT
        .into_iter()
        .enumerate()
        .all(|(slot, key)| {
            context.registers.stages[slot]
                .source
                .as_ref()
                .is_some_and(|source| source.identity() == key)
        })
}
