//! Queue-local immutable selections. All physical and guest-visible work stays downstream.
use super::*;
use crate::native::replay::{image_receipt::Reason, native_shader::banks::ImageBanks};

const SOURCES_PER_STAGE: usize = 8;

struct Packet {
    plan: Arc<Plan>,
    validation: Validation,
    inputs: ImageBanks,
    words: usize,
    used_at: u64,
}

#[derive(Default)]
struct Stage {
    packets: Vec<Packet>,
    newest: usize,
    uses: u64,
}

impl Stage {
    fn find(&self, matches: impl Fn(&Packet) -> bool) -> Option<usize> {
        if self.packets.get(self.newest).is_some_and(&matches) {
            return Some(self.newest);
        }
        self.packets
            .iter()
            .enumerate()
            .find_map(|(id, packet)| (id != self.newest && matches(packet)).then_some(id))
    }

    fn touch(&mut self, id: usize) -> &mut Packet {
        self.uses += 1;
        self.newest = id;
        let packet = &mut self.packets[id];
        packet.used_at = self.uses;
        packet
    }

    fn insert(&mut self, packet: Packet) {
        let prior = self.find(|old| packet.validation.same_selection(&old.validation));
        let id = if let Some(id) = prior {
            self.packets[id] = packet;
            id
        } else if self.packets.len() < SOURCES_PER_STAGE {
            let id = self.packets.len();
            self.packets.push(packet);
            id
        } else {
            let (id, victim) = self
                .packets
                .iter_mut()
                .enumerate()
                .min_by_key(|(_, packet)| packet.used_at)
                .expect("full stage packet set");
            *victim = packet;
            id
        };
        self.touch(id);
    }
}

/// Several recent source/pool selections per stage. Queue handoffs move the
/// owner; the independent lookahead binding shadow starts without packets.
#[derive(Default)]
pub(in crate::native::replay) struct StagePackets {
    slots: Option<Box<[Stage; n::STAGE_COUNT]>>,
}

impl StagePackets {
    fn insert(&mut self, stage: usize, packet: Packet) {
        self.slots
            .get_or_insert_with(|| Box::new(std::array::from_fn(|_| Stage::default())))[stage]
            .insert(packet);
    }
}

#[derive(Clone, Copy)]
enum Fallback {
    NoPacket,
    SourceOrPool,
    BankOwner,
    Plan(Miss),
}

#[derive(Default)]
pub(super) struct Counts {
    checks: u64,
    resolutions_elided: u64,
    key_words_elided: u64,
    nonlatest_hits: u64,
    scene_checks: u64,
    scene_hits: u64,
    fallbacks: [u64; 3],
    plan_rejections: [u64; 5],
    ineligible: u64,
}

impl Counts {
    fn record(&mut self, result: Result<(usize, bool), Fallback>, scene: bool) {
        self.checks += 1;
        self.scene_checks += u64::from(scene);
        match result {
            Ok((words, nonlatest)) => {
                self.resolutions_elided += 1;
                self.key_words_elided += words as u64;
                self.nonlatest_hits += u64::from(nonlatest);
                self.scene_hits += u64::from(scene);
            }
            Err(Fallback::NoPacket) => self.fallbacks[0] += 1,
            Err(Fallback::SourceOrPool) => self.fallbacks[1] += 1,
            Err(Fallback::BankOwner) => self.fallbacks[2] += 1,
            Err(Fallback::Plan(reason)) => self.plan_rejections[reason as usize] += 1,
        }
        if self.checks.is_power_of_two() {
            eprintln!(
                "nvn: queue image packets checks={} handle_passes_elided={} key_builds_elided={} key_words_elided={} nonlatest_hits={} scene_enabled_checks={} scene_enabled_hits={} fallbacks_cold_source_or_pool_bank={:?} rejected_definitions_mappings_null_race={:?} ineligible_slow_plans={}; current counter/null validation and all physical resource admission retained",
                self.checks,
                self.resolutions_elided,
                self.resolutions_elided,
                self.key_words_elided,
                self.nonlatest_hits,
                self.scene_checks,
                self.scene_hits,
                self.fallbacks,
                &self.plan_rejections[1..],
                self.ineligible,
            );
        }
    }
}

impl Executor {
    pub(super) fn retain_native_image_packet(
        &mut self,
        analysis: &n::Analysis,
        banks: &Banks,
        plan: &Arc<Plan>,
        validation: &Validation,
        words: &[handles::Word],
    ) {
        if !immutable_inputs(analysis)
            || words
                .iter()
                .any(|word| !matches!(word, handles::Word::Known(_)))
        {
            // Opaque directories, GPU/guest scalar recovery and unavailable
            // selection still take the ordinary queued lookup.
            self.native_image_plans.packets.ineligible += 1;
            return;
        }
        self.images.stage_packets.insert(
            analysis.program.stage.nvn_index(),
            Packet {
                plan: plan.clone(),
                validation: validation.clone(),
                inputs: banks.image_inputs(),
                words: words.len(),
                used_at: 0,
            },
        );
    }

    pub(super) fn borrow_native_image_packet(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        stage: n::Stage,
        banks: &mut Banks,
    ) -> Result<Option<(Arc<Plan>, Validation)>, Error> {
        let stage = stage.nvn_index();
        let scene = self.gpu.scene_enabled();
        let validation = self.check_native_image_packet(runtime, source, stage, banks)?;
        match validation {
            Ok((id, generation)) => {
                let candidates = &mut self.images.stage_packets.slots.as_mut().unwrap()[stage];
                let nonlatest = id != candidates.newest;
                let packet = candidates.touch(id);
                packet.validation.generation = generation;
                // A normal handle pass pins these same bytes. Do not let a
                // later bank acquisition silently select a different owner.
                banks.pin_image_inputs(&packet.inputs);
                banks.handle_recovery = Reason::NoFacts;
                self.native_image_plans
                    .packets
                    .record(Ok((packet.words, nonlatest)), scene);
                Ok(Some((packet.plan.clone(), packet.validation.clone())))
            }
            Err(reason) => {
                self.native_image_plans.packets.record(Err(reason), scene);
                Ok(None)
            }
        }
    }

    fn check_native_image_packet(
        &self,
        runtime: &Runtime,
        source: &n::Source,
        stage: usize,
        banks: &Banks,
    ) -> Result<Result<(usize, Generation), Fallback>, Error> {
        let Some(stages) = self.images.stage_packets.slots.as_ref() else {
            return Ok(Err(Fallback::NoPacket));
        };
        let candidates = &stages[stage];
        if candidates.packets.is_empty() {
            return Ok(Err(Fallback::NoPacket));
        }
        let Some(id) = candidates.find(|packet| packet.validation.matches(self, source)) else {
            return Ok(Err(Fallback::SourceOrPool));
        };
        let packet = &candidates.packets[id];
        if !banks.image_inputs_match(self, &packet.inputs) {
            return Ok(Err(Fallback::BankOwner));
        }
        let generation = Generation::read(runtime)?;
        if let Some(reason) =
            generation.rejection(runtime, &packet.plan, packet.validation.generation)?
        {
            return Ok(Err(Fallback::Plan(reason)));
        }
        Ok(Ok((id, generation)))
    }
}
