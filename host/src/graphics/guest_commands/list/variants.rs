//! Retain realised list variants under the exact inputs they consumed.
use super::*;

impl List {
    pub fn realize(
        &self,
        incoming: &Context,
        owner: &mut Realize<'_>,
        publisher: &mut dyn Publisher,
    ) -> Result<(Arc<Native>, Context), BootFault> {
        self.realize_to(incoming, owner, &mut Output::new(publisher))
    }

    pub(super) fn realize_to(
        &self,
        incoming: &Context,
        owner: &mut Realize<'_>,
        output: &mut Output<'_>,
    ) -> Result<(Arc<Native>, Context), BootFault> {
        if self.has_draw
            && let Some(plan) = self.plan.get_or_init(|| plan::ExecutionPlan::compile(self))
        {
            return plan.execute(incoming, owner, output);
        }
        let cached = {
            let mut variants = self
                .variants
                .lock()
                .map_err(|_| fault("poisoned native list variants"))?;
            variants.iter_mut().find_map(|variant| {
                variant
                    .with_scope(owner.resources.descriptor_scope(), |entry| {
                        entry.matches(self, incoming, owner).then(|| {
                            let outgoing = if incoming.identity() == entry.incoming.identity() {
                                Ok(entry.outgoing.clone())
                            } else {
                                incoming.applied(&self.patch, owner.values)
                            };
                            outgoing.map(|outgoing| (entry.native.clone(), outgoing))
                        })
                    })
                    .flatten()
            })
        };
        if let Some(cached) = cached {
            let (native, outgoing) = cached?;
            output.whole(native.clone(), owner)?;
            return Ok((native, outgoing));
        }
        if let Some(plan) = self.plan.get_or_init(|| plan::ExecutionPlan::compile(self)) {
            let (native, outgoing) = plan.execute(incoming, owner, output)?;
            self.retain_variant(incoming, owner, &native, &outgoing)?;
            return Ok((native, outgoing));
        }
        let mut native = Native::default();
        let mut pending = None;
        let mut cursor = Cursor::default();
        let mut draws = draws::Draws::default();
        self.encode_parts(
            incoming,
            owner,
            &mut native,
            &mut pending,
            output,
            &mut cursor,
            &mut draws,
        )?;
        draws.drain(owner, &mut native, &mut pending, output, &mut cursor)?;
        native.flush(owner, &mut pending)?;
        output.drain(&native, &mut cursor, owner)?;
        if native.programs.len() >= 128 && std::env::var_os("ZELDA_NVN_PREFLIGHT_ALIASES").is_some()
        {
            let mut kinds = [0usize; 6];
            for part in self.parts.iter() {
                kinds[match part {
                    Part::Barrier(_) => 0,
                    Part::Native(_) => 1,
                    Part::Call { list, .. } if list.state_only.is_some() => 2,
                    Part::Call { .. } => 3,
                    Part::Launch { .. } => 4,
                    Part::Point(_) => 5,
                }] += 1;
            }
            eprintln!(
                "nvn.list_shape programs={} points={} barrier_native_statecall_call_launch_point={kinds:?}",
                native.programs.len(),
                native.points.len()
            );
        }
        let native = Arc::new(native);
        let outgoing = incoming.applied(&self.patch, owner.values)?;
        self.retain_variant(incoming, owner, &native, &outgoing)?;
        Ok((native, outgoing))
    }

    fn retain_variant(
        &self,
        incoming: &Context,
        owner: &Realize<'_>,
        native: &Arc<Native>,
        outgoing: &Context,
    ) -> Result<(), BootFault> {
        if native.unstable {
            return Ok(());
        }
        let mut variants = self
            .variants
            .lock()
            .map_err(|_| fault("poisoned native list variants"))?;
        let variant = Variant {
            queue: owner.queue,
            values: self.sources.iter().map(|a| owner.values[a]).collect(),
            incoming: incoming.clone(),
            outgoing: outgoing.clone(),
            mapping: Some(owner.device.mapping_revision()),
            modes: native.requirements.modes,
            native: native.clone(),
        };
        variants.push_front(DescriptorCached::new(
            variant,
            native.requirements.descriptor_witnesses(),
            owner.resources.descriptor_scope(),
        ));
        variants.truncate(4);
        Ok(())
    }
}
