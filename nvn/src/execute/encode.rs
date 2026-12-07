//! Prepare native launch state outside the guest condition, then gate its action.
use super::*;

impl Launch {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode<'a>(
        &'a self,
        cmd: vk::CommandBuffer,
        scope: DrawScope,
        same_resident_heap: bool,
        mut state: Option<&mut crate::draw::DynamicStateCache<'a>>,
        gate: Option<&crate::predicate::Gate>,
        probe: Option<&super::diagnostic::ExecutionProbe<'_>>,
        stores: crate::output::AttachmentStores,
        load_clears: Option<&crate::draw::AttachmentClears>,
        before_draw: impl FnOnce() -> Result<(), Error>,
    ) -> Result<[u64; 6], Error> {
        let continue_rendering = scope.continued();
        let p = &self.pipeline.0;
        let is_graphics = p.point == vk::PipelineBindPoint::GRAPHICS;
        let same_pipeline = is_graphics
            && state
                .as_deref()
                .and_then(|s| s.graphics_pipeline)
                .is_some_and(|prev| Arc::ptr_eq(prev, p));
        let mut reused = [0; 6];
        if p.heap.is_some()
            && !matches!(
                self.resources.bound().map(Arc::as_ref),
                Some(Bound::DirectHeap(_) | Bound::IndirectHeap(_))
            )
        {
            return Err(Error::Invalid(
                "unresolved descriptor heap at native encoding",
            ));
        }
        let handle = if !same_pipeline {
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
                if is_graphics && let Some(cache) = state.as_deref_mut() {
                    cache.graphics_pipeline = Some(p);
                    if p.raster_values.is_none() {
                        cache.raster = None;
                    }
                    if !p.dynamic_vertex_input {
                        cache.vertex_input = None;
                        cache.vertices_dynamic_stride = false;
                    }
                }
            } else {
                reused[0] = 1;
            }
            let roots = &*self.packet.roots.as_ptr().cast::<[u8; 64]>();
            match self.resources.bound().map(Arc::as_ref) {
                Some(Bound::DirectHeap(plan)) => {
                    plan.vk.bind_direct(cmd, roots, same_resident_heap)
                }
                Some(Bound::IndirectHeap(binding)) => binding.bind(cmd, roots, same_resident_heap),
                set => {
                    if let Some(Bound::Set(set)) = set {
                        vk.cmd_bind_descriptor_sets(cmd, p.point, p.layout, 0, &[set.set], &[]);
                    }
                    vk.cmd_push_constants(cmd, p.layout, p.stages, 0, roots);
                }
            }
            match &self.action {
                Action::Dispatch([x, y, z]) => {
                    execute(gate, cmd, probe, || vk.cmd_dispatch(cmd, *x, *y, *z));
                }
                Action::Indirect(s) => {
                    execute(gate, cmd, probe, || {
                        vk.cmd_dispatch_indirect(cmd, s.span.buffer.handle, s.span.offset)
                    });
                }
                Action::Draw(d) => {
                    if !continue_rendering {
                        d.begin_with_clears(&p.ctx, cmd, stores, load_clears);
                    }
                    before_draw()?;
                    if let Some(declaration) = p.raster_values {
                        let values = d
                            .raster_values
                            .as_ref()
                            .expect("admitted raster parameters");
                        let prior_raster = state
                            .as_deref()
                            .and_then(|s| s.raster)
                            .filter(|(decl, _, _)| *decl == declaration)
                            .map(|(_, prior, colors)| (prior, colors));
                        declaration.encode(values, &p.ctx, cmd, d.colors.len(), prior_raster);
                        if let Some(cache) = state.as_deref_mut() {
                            cache.raster = Some((declaration, values, d.colors.len()));
                        }
                    }
                    let draw = || {
                        reused[1..].copy_from_slice(&d.encode(
                            &p.ctx,
                            cmd,
                            p.dynamic_vertex_input,
                            state,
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
