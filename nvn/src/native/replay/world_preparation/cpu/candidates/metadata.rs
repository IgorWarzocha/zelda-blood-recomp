//! Coverage uses shared declarations, profile groups, group sets and rejection
//! details. Product `profiles` indices name profile_groups, not material rows.
use super::super::publication::string;
use super::{hex, planning::InputGroup};
use shader::archive::vertex_profiles::{Inventory, VertexProfile};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Counts {
    pub unique_sources: usize,
    pub source_group_pairs: usize,
    pub source_loads: usize,
    pub source_analyses: usize,
    pub input_analyses: usize,
    pub rejected_input_signatures: usize,
    pub canonical_candidates: usize,
    source_profile_pairs: usize,
    rejected_source_profile_pairs: usize,
    admitted_source_profile_pairs: usize,
    rejected_profiles_before_source: usize,
    source_load_rejections: usize,
    source_analysis_rejections: usize,
}

#[derive(Default)]
pub(super) struct Metadata {
    profiles: Vec<String>,
    declarations: Vec<String>,
    groups: Vec<String>,
    member_counts: Vec<usize>,
    source_counts: Vec<usize>,
    issues: Vec<String>,
    group_sets: BTreeMap<Vec<usize>, usize>,
    details: BTreeMap<String, usize>,
    pub rejections: Vec<String>,
    pub counts: Counts,
}

fn strings(values: &[String]) -> String {
    values
        .iter()
        .map(|s| string(s))
        .collect::<Vec<_>>()
        .join(",")
}

fn inputs(profile: &VertexProfile) -> String {
    profile
        .inputs
        .iter()
        .map(|i| {
            format!(
                "{{\"name\":{},\"location\":{},\"components\":{},\"scalar\":{}}}",
                string(&i.name),
                i.location,
                i.components,
                string(&format!("{:?}", i.scalar))
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

impl Metadata {
    pub fn new(inventory: &Inventory, groups: &[InputGroup], memberships: &[usize]) -> Self {
        let mut result = Self {
            profiles: inventory.profiles.iter().enumerate().map(|(id, p)| format!(
                "{{\"asset\":{},\"shader_archive\":{},\"shader_model\":{},\"declaration\":{},\"input_group\":{}}}",
                string(&p.asset), string(&p.shader_archive), string(&p.shader_model),
                p.declaration.map_or_else(|| "null".into(), |i| i.to_string()), memberships[id]
            )).collect(),
            declarations: inventory.declarations.iter().map(|d| format!(
                "{{\"providers\":[{}],\"shader_archive\":{},\"shader_model\":{},\"sha256\":{},\"sources\":[{}]}}",
                strings(&d.providers), string(&d.shader_archive), string(&d.shader_model),
                string(&hex(&d.digest)), d.sources.iter().map(|s| string(&hex(s))).collect::<Vec<_>>().join(",")
            )).collect(),
            issues: inventory.issues.clone(),
            ..Self::default()
        };
        for group in groups {
            let profile = &inventory.profiles[group.representative];
            result.groups.push(format!(
                "{{\"declaration\":{},\"profiles\":{:?},\"inputs\":[{}],\"issues\":[{}],\"slot_issues\":[{}]}}",
                profile.declaration.map_or_else(|| "null".into(), |i| i.to_string()),
                group.members, inputs(profile), strings(&profile.issues), strings(&profile.slot_issues)
            ));
            result.member_counts.push(group.members.len());
            result.source_counts.push(group.sources.len());
            result.counts.source_profile_pairs += group.sources.len() * group.members.len();
        }
        result
    }

    pub fn admit(&mut self, groups: &[usize]) {
        self.counts.admitted_source_profile_pairs +=
            groups.iter().map(|&g| self.member_counts[g]).sum::<usize>();
    }

    pub fn skip(&mut self, source: Option<[u8; 32]>, groups: &[usize], stage: &str, detail: &str) {
        let mut groups = groups.to_vec();
        groups.sort_unstable();
        groups.dedup();
        let profile_count: usize = groups.iter().map(|&g| self.member_counts[g]).sum();
        if source.is_some() {
            self.counts.rejected_source_profile_pairs += profile_count;
        } else {
            self.counts.rejected_profiles_before_source += profile_count;
            self.counts.rejected_source_profile_pairs += groups
                .iter()
                .map(|&g| self.member_counts[g] * self.source_counts[g])
                .sum::<usize>();
        }
        match stage {
            "source-load" => self.counts.source_load_rejections += 1,
            "source-analysis" => self.counts.source_analysis_rejections += 1,
            _ => {}
        }
        let next = self.group_sets.len();
        let set = *self.group_sets.entry(groups).or_insert(next);
        let next = self.details.len();
        let rejection = *self.details.entry(detail.into()).or_insert(next);
        self.rejections.push(format!(
            "{{\"source\":{},\"group_set\":{set},\"stage\":{},\"rejection\":{rejection}}}",
            source
                .as_ref()
                .map_or_else(|| "null".into(), |s| string(&hex(s))),
            string(stage)
        ));
    }

    pub fn json(&self, identity: Option<&[u8; 32]>) -> String {
        let mut group_sets = vec![String::new(); self.group_sets.len()];
        for (groups, &id) in &self.group_sets {
            group_sets[id] = format!("{groups:?}");
        }
        let mut details = vec![String::new(); self.details.len()];
        for (detail, &id) in &self.details {
            details[id] = string(detail);
        }
        let c = &self.counts;
        let counts = format!(
            "{{\"material_profiles\":{},\"input_groups\":{},\"declared_source_profile_pairs\":{},\"source_input_group_pairs\":{},\"unique_sources\":{},\"source_load_attempts\":{},\"source_analysis_attempts\":{},\"unique_source_input_analysis_attempts\":{},\"canonical_candidates\":{},\"rejected_source_profile_pairs\":{},\"rejected_profiles_before_source\":{},\"admitted_source_profile_pairs\":{},\"source_load_rejections\":{},\"source_analysis_rejections\":{},\"rejected_input_signatures\":{}}}",
            self.profiles.len(),
            self.groups.len(),
            c.source_profile_pairs,
            c.source_group_pairs,
            c.unique_sources,
            c.source_loads,
            c.source_analyses,
            c.input_analyses,
            c.canonical_candidates,
            c.rejected_source_profile_pairs,
            c.rejected_profiles_before_source,
            c.admitted_source_profile_pairs,
            c.source_load_rejections,
            c.source_analysis_rejections,
            c.rejected_input_signatures
        );
        format!(
            "{{\"version\":2,\"inventory_sha256\":{},\"selection\":\"declared-candidates-not-selected\",\"product_profile_namespace\":\"profile_groups\",\"counts\":{counts},\"declarations\":[{}],\"profiles\":[{}],\"profile_groups\":[{}],\"issues\":[{}],\"rejection_group_sets\":[{}],\"rejection_details\":[{}],\"skipped\":[{}]}}",
            identity.map_or_else(|| "null".into(), |s| string(&hex(s))),
            self.declarations.join(","),
            self.profiles.join(","),
            self.groups.join(","),
            strings(&self.issues),
            group_sets.join(","),
            details.join(","),
            self.rejections.join(",")
        )
    }
}
