//! Prepare native launch state outside the guest condition, then gate its action.
use super::*;

impl Launch {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode(
        &self,
        cmd: vk::CommandBuffer,
        scope: DrawScope,
        same_resident_heap: bool,
        prior: Option<&Self>,
        gate: Option<&crate::predicate::Gate>,
        probe: Option<&super::diagnostic::ExecutionProbe<'_>>,
        stores: crate::output::AttachmentStores,
        before_draw: impl FnOnce() -> Result<(), Error>,
    ) -> Result<[u64; 6], Error> {
        let continue_rendering = scope.continued();
        let p = &self.pipeline.0;
        let prior_launch = prior;
        let prior = prior_launch
            .filter(|prior| Arc::ptr_eq(p, &prior.pipeline.0))
            .and_then(Self::draw);
        let prior_raster = prior_launch
            .filter(|prior| continue_rendering && prior.pipeline.0.raster_values == p.raster_values)
            .and_then(Self::draw)
            .and_then(|draw| {
                draw.raster_values
                    .as_ref()
                    .map(|values| (values, draw.colors.len()))
            });
        let mut reused = [0; 6];
        if p.heap.is_some()
            && !matches!(
                self.resources.bound().map(Arc::as_ref),
                Some(Bound::Heap(_))
            )
        {
            return Err(Error::Invalid(
                "unresolved descriptor heap at native encoding",
            ));
        }
        let handle = if prior.is_none() {
            Some(
                self.pipeline
                    .executable()?
                    .ok_or(Error::Invalid("unresolved executable at native encoding"))?,
            )
        } else {
            None
        };
        let vk = &p.ctx.vk;
        if let Action::Draw(d) = &self.action
            && !continue_rendering
            && let Some(rate) = &d.rate
        {
            if scope == DrawScope::ReopenRate {
                rate.order_reopen(cmd);
            } else {
                rate.convert(cmd);
            }
        }
        unsafe {
            if let Some(handle) = handle {
                vk.cmd_bind_pipeline(cmd, p.point, handle);
            } else {
                reused[0] = 1;
            }
            let roots = &*self.packet.roots.as_ptr().cast::<[u8; 64]>();
            match self.resources.bound().map(Arc::as_ref) {
                Some(Bound::Heap(heap)) => heap.snapshot.bind(cmd, roots, same_resident_heap),
                set => {
                    if let Some(Bound::Set(set)) = set {
                        vk.cmd_bind_descriptor_sets(cmd, p.point, p.layout, 0, &[set.set], &[]);
                    }
                    vk.cmd_push_constants(cmd, p.layout, p.stages, 0, roots);
                }
            }
            match &self.action {
                Action::Dispatch([x, y, z], _) => {
                    execute(gate, cmd, probe, || vk.cmd_dispatch(cmd, *x, *y, *z));
                }
                Action::Indirect(s, _) => {
                    execute(gate, cmd, probe, || {
                        vk.cmd_dispatch_indirect(cmd, s.span.buffer.handle, s.span.offset)
                    });
                }
                Action::Draw(d) => {
                    if !continue_rendering {
                        d.begin(&p.ctx, cmd, stores);
                    }
                    before_draw()?;
                    if let Some(declaration) = p.raster_values {
                        declaration.encode(
                            d.raster_values
                                .as_ref()
                                .expect("admitted raster parameters"),
                            &p.ctx,
                            cmd,
                            d.colors.len(),
                            prior_raster,
                        );
                    }
                    let draw = || {
                        reused[1..].copy_from_slice(&d.encode(
                            &p.ctx,
                            cmd,
                            p.dynamic_vertex_input,
                            prior,
                        ))
                    };
                    execute(gate, cmd, probe, draw);
                }
            }
        }
        Ok(reused)
    }
}

fn execute(
    gate: Option<&crate::predicate::Gate>,
    cmd: vk::CommandBuffer,
    probe: Option<&super::diagnostic::ExecutionProbe<'_>>,
    action: impl FnOnce(),
) {
    let action = || match probe {
        Some(probe) => probe.around(action),
        None => action(),
    };
    if let Some(gate) = gate {
        gate.execute(cmd, action);
    } else {
        action();
    }
}
