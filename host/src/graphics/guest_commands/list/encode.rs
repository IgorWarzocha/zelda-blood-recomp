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
            match part {
                Part::Barrier => {
                    if pending.is_none()
                        && !matches!(parts.peek(), Some(Part::Launch { .. } | Part::Barrier))
                    {
                        native
                            .programs
                            .push(owner.device.barrier_program().map_err(fault)?);
                    } else {
                        pending
                            .get_or_insert_with(|| owner.device.begin_recording())
                            .barrier();
                    }
                }
                Part::Native(program) => {
                    native.flush(owner.device, pending)?;
                    native.programs.push(program.clone());
                }
                Part::Point(point) => {
                    if matches!(point, Point::Engine(engine) if native.engine == Some(*engine)) {
                        continue;
                    }
                    native.flush(owner.device, pending)?;
                    native.point(native.programs.len(), point);
                }
                Part::Call { list, prefix } => {
                    if list.single_launch {
                        if pending.as_ref().is_some_and(|r| r.native_commands() >= 128) {
                            // Limit re-encoding when only part of a long recording needs an alias transfer.
                            native.flush(owner.device, pending)?;
                        }
                        list.encode_parts(&resolve(prefix)?, owner, native, pending)?;
                        continue;
                    }
                    // A state-only call with no ordering transition does not end
                    // its caller's Vulkan recording. The following launch already
                    // carries the called list's outgoing graphics/register state.
                    if !list
                        .state_only
                        .is_some_and(|engine| engine.is_none() || engine == native.engine)
                    {
                        native.flush(owner.device, pending)?;
                    }
                    let context = resolve(prefix)?;
                    let (child, _) = list.realize(&context, owner)?;
                    native.append(&child)?;
                }
                Part::Launch { operation, prefix } => {
                    let context = &resolve(prefix)?;
                    let scene_window_reference = owner.device.scene_window_trace_enabled()
                        && matches!(operation, Launch::Draw(_))
                        && reference_window_stages(context);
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
                    if let Some(test) = condition {
                        native.flush(owner.device, pending)?;
                        let mut body = Native::default();
                        let mut draw = None;
                        if let Err(error) = body
                            .encode(operation, context, owner, &mut draw)
                            .and_then(|()| body.flush(owner.device, &mut draw))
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
        }
        Ok(())
    }
}

// Checked C frame 1760 pass 1160: the reference's final canvas copy draw.
// This labels predicate diagnostics only, never selects or enables a draw.
fn reference_window_stages(context: &Context) -> bool {
    const VS: [u8; 32] = [
        0x46, 0xbe, 0xcb, 0x67, 0xa0, 0x35, 0xd9, 0xf4, 0xff, 0x8b, 0xeb, 0xb9, 0x67, 0xdf, 0x3e,
        0xbb, 0xc8, 0xb9, 0x8f, 0x50, 0xcf, 0x5e, 0x6a, 0x8a, 0x2b, 0x1a, 0x79, 0x6b, 0x8f, 0x92,
        0x9a, 0x26,
    ];
    const FS: [u8; 32] = [
        0x6f, 0x8d, 0xbe, 0x04, 0xb6, 0xdd, 0xa9, 0x60, 0x94, 0x12, 0x6d, 0xe2, 0x8c, 0x16, 0xbc,
        0x0a, 0x99, 0x96, 0xf0, 0x92, 0xe2, 0xe1, 0xe5, 0xa8, 0xe7, 0x89, 0xb2, 0x0e, 0x14, 0xf8,
        0x79, 0x01,
    ];
    [(0, VS), (1, FS)].into_iter().all(|(slot, key)| {
        context.registers.stages[slot]
            .source
            .as_ref()
            .is_some_and(|source| source.identity() == key)
    })
}
