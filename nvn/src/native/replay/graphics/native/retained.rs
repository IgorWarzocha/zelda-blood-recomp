//! Retained complete draw recipes, rebuilt into the ordinary owner-installed cache.
use super::*;
use std::{collections::HashMap, fs, io::Read, path::Path};
mod codec;
mod families;
mod image_projection;
mod pending;
mod prediction;
mod rebuild;
mod stage;

const MAGIC: &[u8; 8] = b"NVNGPS01";
const PENDING_MAGIC: &[u8; 8] = b"NVNGPS02";
const MAX_BYTES: u64 = 16384;

struct Record {
    interface_pending: bool,
    requests: Vec<[u8; 32]>,
    state: Snapshot,
    primitive: i32,
    mesh: bool,
    samples: u32,
    negative: bool,
    formats: Vec<v::Format>,
    depth: v::Format,
    stencil: v::Format,
    bindings: Vec<v::VertexInputBindingDescription>,
    attributes: Vec<v::VertexInputAttributeDescription>,
    shading: g::ShadingRateState,
}

struct Job {
    recipe: g::GraphicsPipelinePreparation,
    options: vk::NativePipelineOptions,
}
impl vk::NativeComputeJob for Job {
    fn id(&self) -> u64 {
        self.recipe.id
    }
    fn spirv(&self) -> &[u32] {
        &[]
    }
    fn bindings(&self) -> &[g::DescriptorBinding] {
        &self.recipe.bindings
    }
    fn options(&self) -> vk::NativePipelineOptions {
        self.options.clone()
    }
    fn graphics(&self) -> Option<&g::GraphicsPipelinePreparation> {
        Some(&self.recipe)
    }
    fn spirv_words(&self) -> usize {
        self.recipe.stages.iter().map(|s| s.spirv.len()).sum()
    }
}

impl Executor {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn retain_graphics_recipe(
        &mut self,
        state: &Snapshot,
        primitive: i32,
        plan: &preflight::Plan,
        formats: &[v::Format],
        depth: v::Format,
        stencil: v::Format,
        bindings: &[v::VertexInputBindingDescription],
        attributes: &[v::VertexInputAttributeDescription],
        shading: g::ShadingRateState,
        mesh: bool,
    ) -> Result<(), Error> {
        if self
            .programs
            .pipelines
            .retained_graphics
            .contains(&plan.key)
        {
            return Ok(());
        }
        // Diagnostic products have no normal retained graphics request.
        if plan
            .recipe
            .products
            .iter()
            .any(|p| p.specialization.fault_capture)
        {
            return Ok(());
        }
        let record = Record {
            interface_pending: false,
            requests: plan
                .recipe
                .products
                .iter()
                .map(|p| n::GraphicsRequest::key(p.identity, &p.specialization))
                .collect(),
            state: state.clone(),
            primitive,
            mesh,
            samples: plan.options.rasterization_samples,
            negative: self.depth_minus_w,
            formats: formats.to_vec(),
            depth,
            stencil,
            bindings: bindings.to_vec(),
            attributes: attributes.to_vec(),
            shading,
        };
        self.persist_graphics_recipe(&record)?;
        self.programs
            .pipelines
            .retained_graphics
            .insert(plan.key.clone());
        Ok(())
    }

    fn persist_graphics_recipe(&mut self, record: &Record) -> Result<(), Error> {
        let payload = codec::encode(&record);
        let digest = n::preparation_digest(&payload);
        let directory = self
            .programs
            .compute
            .root()
            .join("native-graphics-pipelines");
        let name: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let path = directory.join(format!("{name}.pipeline"));
        let mut bytes = if record.interface_pending {
            PENDING_MAGIC.to_vec()
        } else {
            MAGIC.to_vec()
        };
        bytes.extend_from_slice(&digest);
        bytes.extend_from_slice(&payload);
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Error::Argument);
        }
        if path.exists() {
            if fs::read(&path).map_err(io_error)? != bytes {
                return Err(Error::Argument.context("graphics recipe collision"));
            }
        } else {
            n::publish_preparation_record(&path, &bytes).map_err(Error::Unsupported)?;
            eprintln!(
                "nvn: complete native graphics recipe retained stages={} bytes={} interface_pending={}; next startup prepares real PSO, no guest resources",
                record.requests.len(),
                bytes.len(),
                record.interface_pending,
            );
        }
        Ok(())
    }

    pub(in crate::native::replay) fn prepare_retained_graphics(
        &mut self,
        root: &Path,
    ) -> Result<(), Error> {
        let directory = root.join("native-graphics-pipelines");
        let paths = match fs::read_dir(&directory) {
            Ok(entries) => entries
                .map(|e| e.map(|e| e.path()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(io_error)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(io_error(e)),
        };
        let mut paths: Vec<_> = paths
            .into_iter()
            .filter(|p| p.extension().is_some_and(|e| e == "pipeline"))
            .collect();
        paths.sort();
        if paths.is_empty() {
            return Ok(());
        }
        let mut driver = self
            .gpu
            .begin_native_compute_preparation::<Job>()
            .map_err(Error::Renderer)?;
        let mut pending = HashMap::<u64, native_shader::pipeline::Key>::new();
        let mut installed = 0;
        let mut skipped = 0;
        let mut families = families::Families::default();
        let mut image_projections = image_projection::Observed::default();
        let poll = |owner: &mut Executor,
                    driver: &mut vk::NativeComputePreparationSession<Job>,
                    pending: &mut HashMap<_, _>,
                    installed: &mut usize| {
            driver
                .poll(&mut owner.gpu, |_, id, _, _| {
                    owner
                        .programs
                        .pipelines
                        .insert(pending.remove(&id).expect("retained graphics job"), id);
                    owner.native_pipeline_counts[1] += 1;
                    *installed += 1;
                    true
                })
                .map_err(Error::Renderer)?;
            Ok::<(), Error>(())
        };
        stage::run(
            self,
            root,
            &paths,
            |owner, window, index, path, record, source| {
                poll(owner, &mut driver, &mut pending, &mut installed)?;
                let interface_pending = record.interface_pending;
                let requests = record.requests.clone();
                image_projections.record(path, source, &requests);
                let mut products = Vec::with_capacity(requests.len());
                for &request in &requests {
                    let Some(product) = window.get(owner, request, |owner| {
                        poll(owner, &mut driver, &mut pending, &mut installed)?;
                        owner.preparation_progress("GRAPHICS RECIPES", index, paths.len())
                    })?
                    else {
                        skipped += 1;
                        return owner.preparation_progress(
                            "GRAPHICS RECIPES",
                            index + 1,
                            paths.len(),
                        );
                    };
                    products.push(product);
                }
                let (job, key, fetch) = owner
                    .build_retained_graphics_recipe(record, &products, None)?
                    .expect("exact retained recipe cannot decline a qualified stage set");
                if let Some(fetch) = fetch {
                    families.observe(path, source, interface_pending, requests, &key, fetch);
                }
                if owner.programs.pipelines.contains_key(&key)
                    || pending.values().any(|k| k == &key)
                {
                    return owner.preparation_progress("GRAPHICS RECIPES", index + 1, paths.len());
                }
                let mut job = Some(job);
                loop {
                    poll(owner, &mut driver, &mut pending, &mut installed)?;
                    let candidate = job.take().unwrap();
                    let id = candidate.recipe.id;
                    let words: usize = candidate.recipe.stages.iter().map(|s| s.spirv.len()).sum();
                    job = driver.try_submit(candidate).map_err(Error::Renderer)?;
                    if job.is_none() {
                        pending.insert(id, key);
                        eprintln!(
                            "nvn: retained graphics preparation QUEUED id={id} recipe={} words={words} interface_pending={interface_pending}; ordinary exact key awaits owner installation",
                            families::hex(&source),
                        );
                        break;
                    }
                    owner.preparation_progress("GRAPHICS RECIPES", index, paths.len())?;
                    std::thread::sleep(std::time::Duration::from_millis(8));
                }
                owner.preparation_progress("GRAPHICS RECIPES", index + 1, paths.len())
            },
        )?;
        // Keep servicing the window while real bounded jobs drain, then join.
        while !pending.is_empty() {
            driver
                .wait_ready(
                    &mut self.gpu,
                    std::time::Duration::from_millis(50),
                    |_, id, _, _| {
                        self.programs
                            .pipelines
                            .insert(pending.remove(&id).expect("retained graphics job"), id);
                        self.native_pipeline_counts[1] += 1;
                        installed += 1;
                        true
                    },
                )
                .map_err(Error::Renderer)?;
            self.preparation_progress("GRAPHICS PIPELINES", installed, installed + pending.len())?;
        }
        driver
            .finish(&mut self.gpu, |_, _, _, _| true)
            .map_err(Error::Renderer)?;
        eprintln!(
            "nvn: retained graphics recipes={} owner_installed={installed} unavailable_current_products={skipped}; unforeseen variants remain live dependencies, not gameplay acceptance",
            paths.len()
        );
        self.prepare_graphics_image_projections(root, image_projections)?;
        self.prepare_graphics_families(root, families)
    }
}

fn load_graphics_record(path: &Path) -> Result<(Record, [u8; 32]), Error> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(io_error)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() < 40
        || bytes.len() as u64 > MAX_BYTES
        || (&bytes[..8] != MAGIC && &bytes[..8] != PENDING_MAGIC)
        || bytes[8..40] != n::preparation_digest(&bytes[40..])
    {
        return Err(Error::Argument.context(format!("graphics recipe {}", path.display())));
    }
    let source = bytes[8..40].try_into().unwrap();
    Ok((
        codec::decode(&bytes[40..], &bytes[..8] == PENDING_MAGIC)?,
        source,
    ))
}

fn io_error(e: std::io::Error) -> Error {
    Error::Unsupported(format!("native graphics recipe I/O: {e}"))
}
