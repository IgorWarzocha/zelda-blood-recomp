//! Retain realised list variants under the exact inputs they consumed.
use super::*;

impl List {
    #[allow(dead_code)]
    pub async fn realize(
        &self,
        incoming: &Context,
        runtime: &mut Realization<'_>,
        publisher: &mut dyn Publisher,
    ) -> Result<(Arc<Native>, Context), BootFault> {
        self.realize_to(incoming, runtime, &mut Output::new(publisher))
            .await
    }

    pub async fn realize_pipelined(
        &self,
        incoming: &Context,
        runtime: &mut Realization<'_>,
        publisher: &mut dyn Publisher,
        ordered: &mut OrderedStream,
    ) -> Result<Context, BootFault> {
        let (_, outgoing) = self
            .realize_pipelined_to(incoming, runtime, &mut Output::new(publisher), ordered)
            .await?;
        Ok(outgoing)
    }

    pub(super) async fn realize_to(
        &self,
        incoming: &Context,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
    ) -> Result<(Arc<Native>, Context), BootFault> {
        let Some(inputs) = self.inputs.as_ref() else {
            return self
                .plan_for_non_retained()
                .execute(self, incoming, runtime, output, None, false)
                .await;
        };
        if let Some(cached) = self.lookup_variant(inputs, incoming, runtime)? {
            let (native, outgoing) = cached?;
            output.whole(native.clone())?;
            return Ok((native, outgoing));
        }
        let (native, outgoing) = self
            .plan
            .get_or_init(|| plan::ExecutionPlan::compile(self))
            .execute(self, incoming, runtime, output, None, true)
            .await?;
        runtime.run(|owner| self.retain_variant(incoming, owner, &native, &outgoing))?;
        Ok((native, outgoing))
    }

    pub(super) async fn realize_pipelined_to(
        &self,
        incoming: &Context,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
        ordered: &mut OrderedStream,
    ) -> Result<(Arc<Native>, Context), BootFault> {
        let Some(inputs) = self.inputs.as_ref() else {
            return self
                .plan_for_non_retained()
                .execute(self, incoming, runtime, output, Some(ordered), false)
                .await;
        };
        if let Some(cached) = self.lookup_variant(inputs, incoming, runtime)? {
            let (native, outgoing) = cached?;
            ordered
                .push_retained(native.clone(), runtime, output)
                .await?;
            return Ok((native, outgoing));
        }
        let (native, outgoing) = self
            .plan
            .get_or_init(|| plan::ExecutionPlan::compile(self))
            .execute(self, incoming, runtime, output, Some(ordered), true)
            .await?;
        runtime.run(|owner| self.retain_variant(incoming, owner, &native, &outgoing))?;
        Ok((native, outgoing))
    }

    fn plan_for_non_retained(&self) -> Arc<plan::ExecutionPlan> {
        if let Some(plan) = self.plan.get() {
            return plan.clone();
        }
        // Dynamic command buffers are recorded once per frame and never replayed.
        // Skip OnceLock retention and Outgoing compilation on the first execution;
        // promote to the cached plan only if this list is executed again.
        if !self.executed_once.swap(true, Ordering::AcqRel) {
            return plan::ExecutionPlan::compile_ephemeral(self);
        }
        self.plan
            .get_or_init(|| plan::ExecutionPlan::compile(self))
            .clone()
    }

    fn lookup_variant(
        &self,
        inputs: &Inputs,
        incoming: &Context,
        runtime: &mut Realization<'_>,
    ) -> Result<Option<Result<(Arc<Native>, Context), BootFault>>, BootFault> {
        runtime.run(|owner| {
            let mut variants = self
                .variants
                .lock()
                .map_err(|_| fault("poisoned native list variants"))?;
            Ok::<_, BootFault>(variants.iter_mut().find_map(|variant| {
                variant
                    .with_scope(owner.resources.descriptor_scope(), |entry| {
                        entry.matches(self, inputs, incoming, owner).then(|| {
                            let outgoing = if incoming.identity() == entry.incoming.identity() {
                                Ok(entry.outgoing.clone())
                            } else {
                                incoming.applied(&self.patch, owner.values)
                            };
                            outgoing.map(|outgoing| (entry.native.clone(), outgoing))
                        })
                    })
                    .flatten()
            }))
        })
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
