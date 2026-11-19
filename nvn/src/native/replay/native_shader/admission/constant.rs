//! Static constant uses admit their prefix after checking the whole declaration.
use super::*;

impl Admission {
    pub(in crate::native::replay) fn constant(
        &mut self,
        executor: &mut Executor,
        runtime: &Runtime,
        original: Range,
        constant: &n::ConstantUse,
        transients: &mut Vec<u64>,
        readonly: Option<&ReadOnlyInputs>,
    ) -> Result<(u64, u64, u64), Error> {
        let bytes = crate::native::constant_window::bytes(constant, original.size);
        if bytes == original.size || executor.command_cursor.is_none() {
            return self.range(executor, runtime, original, transients, readonly);
        }
        // A prefix cannot erase an original unavailable binding witness.
        if runtime.captured_storage_failure(original)?.is_some() {
            return self.range(executor, runtime, original, transients, readonly);
        }
        self.begin(executor, runtime)?;
        let catalog = runtime.pool_catalog()?;
        let mapping = catalog.mapping_generation();
        let full = match executor
            .declared_buffer_span(mapping, original)
            .or_else(|| self.declarations.as_ref()?.span(mapping, original))
        {
            Some(span) => span,
            None => self.live_geometry.resolve(&catalog, original)?,
        };
        drop(catalog);
        let outcome = self.range_inner(
            executor,
            runtime,
            Range {
                size: bytes,
                ..original
            },
            transients,
            Some((
                mapping,
                Span {
                    size: bytes,
                    ..full
                },
            )),
            readonly,
            InputKind::Constant,
            Some(original),
        )?;
        Ok(outcome.binding)
    }
}
