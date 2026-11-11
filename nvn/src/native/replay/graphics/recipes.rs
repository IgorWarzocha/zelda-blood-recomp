//! Portable, actual-used graphics recipes. No guest addresses or Vulkan handles
//! are persisted. Compiler/driver changes rebuild the known recipes, not discard
//! them: exact full-answer source variants name requests in ShaderService.
mod codec;

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

use super::{Error, Executor, pipeline::PipelineStage, shaders::declarations, state::Snapshot};
use vk::graphics::{self as g, api as v};

const LEGACY_MAGIC: &[u8; 8] = b"NVNGFX01";
const V2_MAGIC: &[u8; 8] = b"NVNGFX02";
const V3_MAGIC: &[u8; 8] = b"NVNGFX03";
const MAGIC: &[u8; 8] = b"NVNGFX04";
const MAX_RECIPE_BYTES: u64 = 64 * 1024;

#[derive(Clone)]
pub(super) struct Recipe {
    state: Snapshot,
    primitive: i32,
    sources: Vec<[u8; 32]>,
    native_counts: Option<Vec<Vec<super::super::bindless::Count>>>,
    origin: Option<PathBuf>,
    colors: Vec<v::Format>,
    depth: v::Format,
    stencil: v::Format,
    bindings: Vec<v::VertexInputBindingDescription>,
    attributes: Vec<v::VertexInputAttributeDescription>,
    negative_one_to_one: bool,
}

pub(in crate::native::replay) struct Recipes {
    directory: PathBuf,
    known: HashSet<Vec<u8>>,
    pending: Vec<Recipe>,
    captured: HashMap<u64, HashSet<(Vec<[u8; 32]>, Vec<Vec<super::super::bindless::Count>>)>>,
}

struct PreparedRecipe {
    recipe: Recipe,
    changed: bool,
    obsolete: Option<PathBuf>,
    number: usize,
}

impl Recipes {
    pub(in crate::native::replay) fn open(cache: &Path) -> Result<Self, Error> {
        let directory = cache.join("graphics-recipes");
        fs::create_dir_all(&directory).map_err(io_error)?;
        let mut paths = fs::read_dir(&directory)
            .map_err(io_error)?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(io_error)?;
        paths.sort();
        let mut known = HashSet::new();
        let mut pending = Vec::new();
        let mut invalidated = 0;
        for path in paths {
            if path.extension().is_none_or(|ext| ext != "recipe") {
                continue;
            }
            let mut bytes = Vec::new();
            fs::File::open(&path)
                .map_err(io_error)?
                .take(MAX_RECIPE_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(io_error)?;
            // V1 discarded full Answers when a shader use mask merged them.
            // It is an obsolete derived cache, not recoverable source data.
            // Invalidate it once instead of permanently requiring recapture.
            if bytes.starts_with(LEGACY_MAGIC) {
                fs::remove_file(&path).map_err(io_error)?;
                invalidated += 1;
                eprintln!(
                    "nvn: invalidated obsolete graphics recipe schema=1 path={}",
                    path.display()
                );
                continue;
            }
            if bytes.len() < 16
                || bytes.len() as u64 > MAX_RECIPE_BYTES
                || (&bytes[..8] != MAGIC && &bytes[..8] != V3_MAGIC && &bytes[..8] != V2_MAGIC)
            {
                return Err(invalid(&path, "unsupported version or truncated recipe"));
            }
            let checksum = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
            if checksum != fingerprint(&bytes[16..], fingerprint(&bytes[..8], 0xcbf29ce484222325)) {
                return Err(invalid(&path, "checksum mismatch"));
            }
            let mut recipe =
                Recipe::decode(&bytes[16..], &bytes[..8] != V2_MAGIC, &bytes[..8] == MAGIC)
                    .map_err(|e| e.context(format!("graphics recipe {}", path.display())))?;
            recipe.origin = Some(path);
            if known.insert(identity(&bytes[16..])) {
                pending.push(recipe);
            }
        }
        if invalidated != 0 {
            fs::File::open(&directory)
                .map_err(io_error)?
                .sync_all()
                .map_err(io_error)?;
            eprintln!(
                "nvn: graphics recipe coverage RESET obsolete_v1_removed={invalidated} exact_variant_recipes_retained={}; historical ambiguous combinations were not mapped; original shader sources unchanged; new actual combinations will be captured",
                pending.len()
            );
        }
        Ok(Self {
            directory,
            known,
            pending,
            captured: HashMap::new(),
        })
    }

    pub(in crate::native::replay) fn required_variants(&self) -> Vec<[u8; 32]> {
        let mut variants: Vec<_> = self
            .pending
            .iter()
            .flat_map(|recipe| recipe.sources.iter().copied())
            .collect();
        variants.sort_unstable();
        variants.dedup();
        variants
    }

    fn record(&mut self, recipe: &Recipe) -> Result<(), Error> {
        if recipe.native_counts.is_none() {
            return Err(Error::Unsupported(
                "cannot persist graphics recipe without proven native descriptor counts".into(),
            ));
        }
        let bytes = recipe.encode();
        let identity = identity(&bytes);
        if self.known.contains(&identity) {
            return Ok(());
        }
        let first = file_checksum(&bytes);
        let second = fingerprint(&identity, 0x84222325cbf29ce4);
        let path = self
            .directory
            .join(format!("{first:016x}{second:016x}.recipe"));
        let mut file_bytes = MAGIC.to_vec();
        file_bytes.extend_from_slice(&first.to_le_bytes());
        file_bytes.extend_from_slice(&bytes);
        if path.exists() {
            if fs::read(&path).map_err(io_error)? != file_bytes {
                return Err(invalid(&path, "content identity collision"));
            }
        } else {
            let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
            let result = (|| -> std::io::Result<()> {
                let mut file = fs::File::create(&temporary)?;
                file.write_all(&file_bytes)?;
                file.sync_all()?;
                fs::rename(&temporary, &path)?;
                fs::File::open(&self.directory)?.sync_all()
            })();
            if result.is_err() {
                let _ = fs::remove_file(&temporary);
            }
            result.map_err(io_error)?;
        }
        self.known.insert(identity);
        Ok(())
    }

    fn accept_prepared(&mut self, pipeline: u64, prepared: PreparedRecipe) -> Result<(), Error> {
        if prepared.changed {
            self.record(&prepared.recipe)?;
            if let Some(path) = prepared.obsolete {
                fs::remove_file(path).map_err(io_error)?;
                fs::File::open(&self.directory)
                    .map_err(io_error)?
                    .sync_all()
                    .map_err(io_error)?;
            }
            eprintln!(
                "nvn: graphics recipe dependencies migrated recipe={} pipeline={pipeline}",
                prepared.number
            );
        }
        let counts = prepared.recipe.native_counts.as_ref().ok_or_else(|| {
            Error::Unsupported("prepared graphics recipe lacks layout facts".into())
        })?;
        self.captured
            .entry(pipeline)
            .or_default()
            .insert((prepared.recipe.sources, counts.clone()));
        Ok(())
    }
}

impl Executor {
    pub(in crate::native::replay) fn prepare_graphics_recipes(&mut self) -> Result<(), Error> {
        let recipes = std::mem::take(&mut self.pipeline_recipes.pending);
        let total = recipes.len();
        let started = std::time::Instant::now();
        let mut invalidated = 0;
        let mut ready = 0;
        let mut queued = HashMap::new();
        let mut keys = HashMap::new();
        let mut completions: HashMap<u64, Vec<PreparedRecipe>> = HashMap::new();
        let mut jobs = Vec::new();
        eprintln!("nvn: graphics preparation start known_recipes={total}");
        self.preparation_progress("GRAPHICS RECIPES", 0, total)?;
        for (index, recipe) in recipes.iter().enumerate() {
            let artifacts = self
                .shaders
                .prepare_variants(&recipe.sources)
                .map_err(Error::Shader)?;
            let original = &recipe.sources;
            if artifacts.len() != original.len() {
                return Err(Error::Unsupported(
                    "graphics preparation dependency count changed".into(),
                ));
            }
            let mut current = recipe.clone();
            let variants: Vec<_> = artifacts
                .iter()
                .map(|shader| shader.source_variant)
                .collect();
            if variants.iter().any(|id| *id == [0; 32]) {
                return Err(Error::Unsupported(
                    "graphics preparation returned no exact source variant".into(),
                ));
            }
            current.sources = variants.clone();
            let mut changed = current.sources != recipe.sources;
            if current.native_counts.is_none() {
                if artifacts
                    .iter()
                    .any(|s| s.textures.iter().any(|r| r.native_table == 1))
                {
                    // V2 captured exact source requests but no dynamic layout
                    // cardinality. Do not invent counts from today's guest state.
                    if let Some(path) = &recipe.origin {
                        fs::remove_file(path).map_err(io_error)?;
                        fs::File::open(&self.pipeline_recipes.directory)
                            .map_err(io_error)?
                            .sync_all()
                            .map_err(io_error)?;
                    }
                    invalidated += 1;
                    eprintln!(
                        "nvn: graphics recipe coverage RESET obsolete_v2_bindless_layout_removed={} exact shader source variants retained; dynamic descriptor counts were never captured",
                        index + 1
                    );
                    self.preparation_progress("GRAPHICS RECIPES", index + 1, total)?;
                    continue;
                }
                // Current rehydrated sources prove this exact recipe has no
                // native runtime arrays, so empty facts are lossless.
                current.native_counts = Some(vec![Vec::new(); artifacts.len()]);
                changed = true;
            }
            if changed {
                for (&original, shader) in original.iter().zip(&artifacts) {
                    if original != shader.source_variant {
                        eprintln!(
                            "nvn: graphics recipe variant rehydrated recipe={} original={:?} current={:?} input={:?} key={:?}",
                            index + 1,
                            shader::InputId::from(original),
                            shader::InputId::from(shader.source_variant),
                            shader.input_id,
                            shader.cache_key
                        );
                    }
                }
            }
            let counts = current
                .native_counts
                .as_ref()
                .ok_or_else(|| Error::Unsupported("graphics recipe lacks layout facts".into()))?;
            let (shaders, declared) = recipe_shaders(&artifacts, counts)?;
            let key = self.graphics_pipeline_key(
                &recipe.state,
                recipe.primitive,
                &shaders,
                &declared,
                &recipe.colors,
                recipe.depth,
                recipe.stencil,
                &recipe.bindings,
                &recipe.attributes,
                recipe.negative_one_to_one,
            )?;
            let installed = self.graphics_pipelines.get(&key).copied();
            let id = if let Some(id) = installed {
                id
            } else if let Some(&id) = queued.get(&key) {
                id
            } else {
                let id = self.id()?;
                jobs.push(self.graphics_pipeline_description(
                    id,
                    &recipe.state,
                    recipe.primitive,
                    &shaders,
                    &declared,
                    &recipe.colors,
                    recipe.depth,
                    recipe.stencil,
                    &recipe.bindings,
                    &recipe.attributes,
                    recipe.negative_one_to_one,
                )?);
                queued.insert(key.clone(), id);
                keys.insert(id, key);
                id
            };
            let prepared = PreparedRecipe {
                recipe: current,
                changed,
                obsolete: if changed && recipe.native_counts.is_none() {
                    recipe.origin.clone()
                } else {
                    None
                },
                number: index + 1,
            };
            if installed.is_some() {
                self.pipeline_recipes.accept_prepared(id, prepared)?;
                ready += 1;
            } else {
                completions.entry(id).or_default().push(prepared);
            }
            self.preparation_progress("GRAPHICS RECIPES", index + 1, total)?;
        }
        let active = total - invalidated;
        self.preparation_progress("GRAPHICS PIPELINES", ready, active)?;
        let screen = &mut self.preparation;
        let installed = &mut self.graphics_pipelines;
        let recipes = &mut self.pipeline_recipes;
        let mut progress_error = None;
        let result = self.gpu.install_graphics_preparation(&jobs, |gpu, id, native_ready, native_total| {
            let Some(key) = keys.remove(&id) else { progress_error = Some(Error::Argument); return false; };
            installed.insert(key, id);
            let Some(records) = completions.remove(&id) else { progress_error = Some(Error::Argument); return false; };
            for record in records {
                if let Err(error) = recipes.accept_prepared(id, record) { progress_error = Some(error); return false; }
                ready += 1;
            }
            if let Some(screen) = screen.as_mut() {
                if let Err(error) = screen.show(gpu, "GRAPHICS PIPELINES", ready, active) { progress_error = Some(error); return false; }
            }
            eprintln!("nvn: graphics preparation progress ready={ready} total={active} native_ready={native_ready} native_total={native_total} id={id} elapsed_ms={}", started.elapsed().as_millis());
            true
        });
        if let Some(error) = progress_error {
            return Err(error);
        }
        result.map_err(Error::Renderer)?;
        if ready != active || !completions.is_empty() {
            return Err(Error::Argument);
        }
        eprintln!(
            "nvn: graphics preparation complete ready={ready} unique_native_jobs={} invalidated_unrecoverable_layouts={invalidated} elapsed_ms={}",
            jobs.len(),
            started.elapsed().as_millis()
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_graphics_recipe(
        &mut self,
        pipeline: u64,
        state: &Snapshot,
        primitive: i32,
        shaders: &[PipelineStage<'_>],
        colors: &[v::Format],
        depth: v::Format,
        stencil: v::Format,
        bindings: &[v::VertexInputBindingDescription],
        attributes: &[v::VertexInputAttributeDescription],
        negative_one_to_one: bool,
    ) -> Result<(), Error> {
        let variants: Vec<_> = shaders.iter().map(|s| s.shader.source_variant).collect();
        if variants.iter().any(|id| *id == [0; 32]) {
            return Err(Error::Unsupported(
                "live graphics request has no exact full-answer source variant".into(),
            ));
        }
        let counts: Vec<_> = shaders.iter().map(|s| s.native_counts.to_vec()).collect();
        let capture = (variants.clone(), counts.clone());
        if self
            .pipeline_recipes
            .captured
            .get(&pipeline)
            .is_some_and(|seen| seen.contains(&capture))
        {
            return Ok(());
        }
        self.pipeline_recipes.record(&Recipe {
            state: state.clone(),
            primitive,
            sources: variants.clone(),
            native_counts: Some(counts),
            origin: None,
            colors: colors.to_vec(),
            depth,
            stencil,
            bindings: bindings.to_vec(),
            attributes: attributes.to_vec(),
            negative_one_to_one,
        })?;
        self.pipeline_recipes
            .captured
            .entry(pipeline)
            .or_default()
            .insert(capture);
        eprintln!(
            "nvn: graphics exact recipe captured pipeline={pipeline} stages={} schema=3",
            shaders.len()
        );
        Ok(())
    }
}

fn recipe_shaders<'a>(
    artifacts: &'a [shader::TranslatedShader],
    counts: &'a [Vec<super::super::bindless::Count>],
) -> Result<(Vec<PipelineStage<'a>>, Vec<g::DescriptorBinding>), Error> {
    if artifacts.len() != counts.len() {
        return Err(Error::Unsupported(
            "graphics recipe stage layout count mismatch".into(),
        ));
    }
    let mut stages = Vec::new();
    let mut bindings = vec![g::DescriptorBinding {
        binding: 0,
        kind: v::DescriptorType::UNIFORM_BUFFER,
        count: 1,
        stages: v::ShaderStageFlags::empty(),
    }];
    let mut offset = 0;
    let mut seen = v::ShaderStageFlags::empty();
    for (shader, native_counts) in artifacts.iter().zip(counts) {
        let flags = match shader.stage {
            shader::Stage::Vertex => v::ShaderStageFlags::VERTEX,
            shader::Stage::Fragment => v::ShaderStageFlags::FRAGMENT,
            shader::Stage::Task => v::ShaderStageFlags::TASK_EXT,
            shader::Stage::Mesh => v::ShaderStageFlags::MESH_EXT,
            _ => {
                return Err(Error::Unsupported(
                    "non-graphics shader in graphics recipe".into(),
                ));
            }
        };
        if seen.intersects(flags) {
            return Err(Error::Unsupported(
                "duplicate stage in graphics recipe".into(),
            ));
        }
        seen |= flags;
        let declared = declarations(shader, flags, offset, native_counts)?;
        let next = declared.iter().map(|b| b.binding).max().unwrap_or(offset);
        bindings[0].stages |= flags;
        bindings.extend(declared);
        stages.push(PipelineStage {
            shader,
            binding_offset: offset,
            native_counts,
        });
        offset = next;
    }
    Ok((stages, bindings))
}

fn fingerprint(bytes: &[u8], seed: u64) -> u64 {
    bytes.iter().fold(seed, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}
fn file_checksum(payload: &[u8]) -> u64 {
    let seed = fingerprint(MAGIC, 0xcbf29ce484222325);
    fingerprint(payload, seed)
}
fn identity(bytes: &[u8]) -> Vec<u8> {
    let mut identity = MAGIC.to_vec();
    identity.extend_from_slice(bytes);
    identity
}
fn invalid(path: &Path, reason: &str) -> Error {
    Error::Unsupported(format!(
        "graphics pipeline recipe {}: {reason}; preparation cannot declare readiness",
        path.display()
    ))
}
fn io_error(error: std::io::Error) -> Error {
    Error::Unsupported(format!("graphics pipeline recipe persistence: {error}"))
}
