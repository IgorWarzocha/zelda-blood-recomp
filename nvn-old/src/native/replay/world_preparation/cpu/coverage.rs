//! Coverage of current archive declarations, separate from retained variant work.
use super::publication::string;
use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

#[derive(Default)]
struct SourceState {
    eligibility: Option<String>,
    detail: Option<String>,
    archive_artifact: Option<[u8; 32]>,
    retained: BTreeSet<[u8; 32]>,
    candidates: BTreeSet<[u8; 32]>,
}

pub(super) struct Coverage {
    inventory: shader::archive::SourceInventory,
    sources: BTreeMap<[u8; 32], SourceState>,
    requests: Vec<String>,
    asset_metadata: String,
    asset_products: Vec<String>,
    whole_title: bool,
    target: CpuPreparationTarget,
    graphics: Option<graphics::Device>,
    inventory_digest: Option<[u8; 32]>,
    producer_revision: Option<String>,
    fault: Option<[u8; 32]>,
    work: String,
    directory: PathBuf,
}

impl Coverage {
    pub(super) fn new(
        root: &Path,
        whole_title: bool,
        work: &str,
        target: CpuPreparationTarget,
        graphics: Option<graphics::Device>,
        fault: Option<[u8; 32]>,
    ) -> Result<Self, Error> {
        let inventory = if whole_title {
            shader::archive::SourceInventory::load_native(root)
                .map_err(|e| fail(format!("{e:?}")))?
        } else {
            shader::archive::SourceInventory::default()
        };
        let inventory_digest = if whole_title {
            Some(n::preparation_digest(
                &std::fs::read(root.join("native-programs.inventory"))
                    .map_err(|e| fail(e.to_string()))?,
            ))
        } else {
            None
        };
        let producer_revision = std::env::var("ZELDA_OFFLINE_PRODUCER_REVISION").ok();
        if producer_revision.as_ref().is_some_and(|r| {
            !(40..=64).contains(&r.len())
                || !r
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }) {
            return Err(fail("invalid offline producer revision"));
        }
        let sources = inventory
            .programs
            .iter()
            .flat_map(|p| &p.stages)
            .map(|s| (s.source, SourceState::default()))
            .collect();
        let directory = PathBuf::from("native-offline-coverage")
            .join(n::compiler_identity())
            .join(work);
        Ok(Self {
            inventory,
            sources,
            requests: Vec::new(),
            asset_metadata: "null".into(),
            asset_products: Vec::new(),
            whole_title,
            target,
            graphics,
            inventory_digest,
            producer_revision,
            fault,
            work: work.into(),
            directory,
        })
    }

    pub(super) fn source(
        &mut self,
        identity: [u8; 32],
        eligibility: &str,
        artifact: Option<[u8; 32]>,
        detail: Option<String>,
    ) {
        let state = self.sources.entry(identity).or_default();
        state.eligibility = Some(eligibility.into());
        state.archive_artifact = artifact;
        state.detail = detail;
    }

    pub(super) fn assets(&mut self, candidates: &candidates::Candidates) {
        self.asset_metadata = candidates.metadata();
    }

    pub(super) fn candidate_artifact(
        &mut self,
        identity: [u8; 32],
        originals: &[[u8; 32]],
        profiles: &[usize],
        fingerprint: [u8; 32],
        warm: bool,
    ) {
        for source in originals {
            self.sources
                .entry(*source)
                .or_default()
                .candidates
                .insert(fingerprint);
        }
        self.asset_products.push(format!("{{\"candidate\":{},\"status\":\"checked-artifact-not-selected\",\"fingerprint\":{},\"warm\":{warm},\"profiles\":{profiles:?},\"originals\":[{}]}}",
            string(&hex(&identity)), string(&hex(&fingerprint)), originals.iter().map(|s| string(&hex(s))).collect::<Vec<_>>().join(",")));
    }

    pub(super) fn candidate_unavailable(&mut self, identity: [u8; 32], detail: &str) {
        self.asset_products.push(format!(
            "{{\"candidate\":{},\"status\":\"unavailable\",\"detail\":{}}}",
            string(&hex(&identity)),
            string(detail)
        ));
    }

    pub(super) fn artifact(
        &mut self,
        kind: &str,
        request: [u8; 32],
        source: [u8; 32],
        originals: &[[u8; 32]],
        fingerprint: [u8; 32],
    ) {
        for original in originals {
            self.sources
                .entry(*original)
                .or_default()
                .retained
                .insert(fingerprint);
        }
        self.requests.push(format!(
            "{{\"kind\":{},\"request\":{},\"source\":{},\"fingerprint\":{},\"originals\":[{}]}}",
            string(kind),
            string(&hex(&request)),
            string(&hex(&source)),
            string(&hex(&fingerprint)),
            originals
                .iter()
                .map(|s| string(&hex(s)))
                .collect::<Vec<_>>()
                .join(",")
        ));
    }

    pub(super) fn unavailable(&mut self, request: [u8; 32], detail: &str) {
        self.requests.push(format!(
            "{{\"kind\":\"unresolved-retained-graphics\",\"request\":{},\"detail\":{}}}",
            string(&hex(&request)),
            string(detail)
        ));
    }

    pub(super) fn programs(&self) -> usize {
        self.inventory.programs.len()
    }
    pub(super) fn stages(&self) -> usize {
        self.inventory.programs.iter().map(|p| p.stages.len()).sum()
    }
    pub(super) fn unresolved(&self) -> usize {
        self.inventory
            .programs
            .iter()
            .flat_map(|p| &p.stages)
            .filter(|s| {
                self.sources
                    .get(&s.source)
                    .is_none_or(|state| state.archive_artifact.is_none())
            })
            .count()
    }
    // A declaration inventory does not enumerate every runtime typed variant.
    pub(super) fn ready(&self) -> bool {
        false
    }

    pub(super) fn save(&self, root: &Path, complete: bool) -> Result<(PathBuf, [u8; 32]), Error> {
        let mut declarations = Vec::new();
        for (program_index, program) in self.inventory.programs.iter().enumerate() {
            for (stage_index, stage) in program.stages.iter().enumerate() {
                let state = self.sources.get(&stage.source).ok_or(Error::Argument)?;
                let class = match state.eligibility.as_deref() {
                    Some("compiled") => {
                        "compiled-source-only-variant; runtime-typed-variants-not-enumerated"
                    }
                    Some("typed") if !state.candidates.is_empty() && state.retained.is_empty() => {
                        "asset-declared-vertex-candidates-compiled; selected-runtime-variants-unresolved"
                    }
                    Some("typed") if state.retained.is_empty() => {
                        "exact-graphics-interface-image-sampler-facts-required; no-retained-typed-artifact"
                    }
                    Some("typed") => {
                        "retained-exact-variants-compiled; unseen-interface-image-sampler-variants-unresolved"
                    }
                    Some("unavailable") => "compiler-source-eligibility-failure",
                    _ => "source-not-examined",
                };
                declarations.push(format!("{{\"program_index\":{program_index},\"program\":{},\"stage_index\":{stage_index},\"stage\":{},\"source\":{},\"archive_artifact\":{},\"retained_artifacts_using_source\":[{}],\"asset_candidate_artifacts_using_source\":[{}],\"unresolved_class\":{},\"detail\":{}}}",
                    string(&program.name), string(&format!("{:?}", stage.stage)), string(&hex(&stage.source)),
                    state.archive_artifact.as_ref().map_or_else(|| "null".into(), |a| string(&hex(a))),
                    state.retained.iter().map(|a| string(&hex(a))).collect::<Vec<_>>().join(","),
                    state.candidates.iter().map(|a| string(&hex(a))).collect::<Vec<_>>().join(","),
                    string(class), state.detail.as_deref().map_or_else(|| "null".into(), string)));
            }
        }
        let (subgroups, sampled) = self.graphics.map_or_else(
            || ("null".into(), "null".into()),
            |(s, cap)| (format!("{:?}", s), cap.to_string()),
        );
        let text = format!(
            "{{\"version\":2,\"scope\":{},\"compiler\":{},\"optimize\":{},\"work\":{},\"producer_revision\":{},\"inventory_sha256\":{},\"archive_discovery_id\":{},\"fault_source\":{},\"producer_completed\":{complete},\"whole_title_graphics_ready\":false,\"compiled_declared_source_variants\":{},\"unresolved_declarations\":{},\"target\":{{\"route\":{},\"compute_subgroup\":{},\"dynamic_offsets\":{},\"cooperative_matrix\":{},\"preserved_float16\":{},\"denorm_flush_32\":{},\"graphics_subgroups_v_tc_te_g_f_c_t_m\":{subgroups},\"sampled_capacity_limit\":{sampled}}},\"declarations\":[{}],\"retained_requests\":[{}],\"asset_vertex_inventory\":{},\"asset_vertex_products\":[{}]}}\n",
            string(if self.whole_title {
                "current-archive-declarations"
            } else {
                "known-requests-only-not-whole-title"
            }),
            string(n::compiler_identity()),
            n::optimization_enabled().map_err(|e| fail(e.to_string()))?,
            string(&self.work),
            self.producer_revision
                .as_deref()
                .map_or_else(|| "null".into(), string),
            self.inventory_digest
                .as_ref()
                .map_or_else(|| "null".into(), |d| string(&hex(d))),
            string(shader::archive::discovery_identity()),
            self.fault
                .as_ref()
                .map_or_else(|| "null".into(), |d| string(&hex(d))),
            self.stages() - self.unresolved(),
            self.unresolved(),
            string(self.target.route()),
            self.target.compute_subgroup_size,
            self.target.dynamic_texture_offsets,
            self.target.cooperative_matrix,
            self.target.preserved_float16,
            self.target.denorm_flush_32,
            declarations.join(","),
            self.requests.join(","),
            self.asset_metadata,
            self.asset_products.join(",")
        );
        let digest = n::preparation_digest(text.as_bytes());
        // Published events may be fetched after a later coverage update. Each
        // event owns immutable bytes, not a mutable per-work latest filename.
        let path = self.directory.join(format!("{}.json", hex(&digest)));
        n::publish_preparation_record(&root.join(&path), text.as_bytes()).map_err(fail)?;
        Ok((path, digest))
    }
}

fn fail(detail: impl Into<String>) -> Error {
    Error::Unsupported(detail.into())
}
