//! Descriptor admission is a resource-value layer, separate from executable structure.
use super::*;

impl Cache {
    pub(super) fn select_material(
        &mut self,
        source: &Arc<n::Source>,
        analysis: &n::Analysis,
        descriptor_usage: [bool; 2],
        words: Arc<[Option<u32>]>,
        directory: &Pools<'_>,
        caps: &nvn::GpuCaps,
        program: Option<&resident::QualificationProgram>,
    ) -> Result<materials::Selected, BootFault> {
        let key = materials::Key {
            source: source.identity(),
            directories: directory.identities(descriptor_usage),
            words,
            null_descriptor: caps.null_descriptor,
        };
        let catalogues = &mut self.catalogues;
        self.selections.select(key, directory.resources.descriptor_scope(), |words| {
            let witnesses = directory.stamps(descriptor_usage)?.map(|stamp| stamp.map(|stamp| stamp.witness()));
            let descriptors = Descriptors::select(analysis, words, directory, catalogues, &witnesses, caps.null_descriptor)?;
            static TRACE_WIDE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
                std::env::var_os("ZELDA_TRACE_WIDE_TEXTURE_SELECTION").is_some()
            });
            if *TRACE_WIDE {
                let elements = descriptors.images.iter().map(|group| group.elements.len()).sum::<usize>();
                if elements >= 64 {
                    let unknown = analysis.images.iter().zip(words).filter(|(_, word)| word.is_none())
                        .map(|(usage, _)| (usage.instruction, usage.handle,
                            analysis.image_handle_sources.iter().find(|fact| fact.instruction == usage.instruction)
                                .map(|fact| match &fact.value { n::ImageHandleValue::Loaded(_) => "loaded", n::ImageHandleValue::Scalar(_) => "scalar" })))
                        .collect::<Vec<_>>();
                    eprintln!("nvn: wide texture selection source={} stage={:?} elements={elements} unknown={unknown:?}",
                        startup::hex(source.identity()), analysis.program.stage);
                }
            }
            let witnesses = directory.selection_witnesses(analysis, words, &descriptors, &witnesses)?;
            let material = match program {
                Some(program) => resident::Material::new_prepared(descriptors, program, words),
                None => resident::Material::new(descriptors, analysis, words),
            };
            Ok((material, witnesses))
        })
    }
}
