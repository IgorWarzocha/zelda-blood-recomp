use super::*;
use crate::native::DeviceSession;

impl Executor {
    pub(super) fn construct_native_image_plan(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        analysis: &n::Analysis,
        words: &[handles::Word],
        sampled_capacity: u32,
        generation: Generation,
    ) -> Result<(Plan, Vec<diagnostics::Admission>, bool), Error> {
        let shape = match self.programs.products.source_plan(&source.identity()) {
            Some(plan) => plan.sampled_shape.clone(),
            None => generic::Shape::new(analysis).map(Arc::new),
        };
        if let Some(shape) = shape.as_ref().filter(|_| sampled_capacity >= 4) {
            self.native_image_plans.sampled_shape_attempts += 1;
            if let Some((mut plan, admissions)) =
                self.admit_sampled_shape(runtime, shape, analysis, words)?
            {
                plan.finish(runtime, analysis.program.stage, sampled_capacity)?;
                if Generation::read(runtime)? == generation {
                    self.native_image_plans.sampled_shape_built += 1;
                    return Ok((plan, admissions, true));
                }
                self.native_image_plans.sampled_shape_races += 1;
            }
        }
        self.native_image_plans.exact_builds += 1;
        let (mut plan, admissions) = self.build_native_image_plan(runtime, analysis, words)?;
        plan.abi = plan.generic_sampled_d2(shape.as_ref(), analysis, words, sampled_capacity);
        plan.finish(runtime, analysis.program.stage, sampled_capacity)?;
        Ok((plan, admissions, Generation::read(runtime)? == generation))
    }
}
