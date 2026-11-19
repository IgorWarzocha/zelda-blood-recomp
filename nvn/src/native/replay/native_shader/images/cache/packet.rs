//! Queue-local immutable selections. All physical and guest-visible work stays downstream.
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::{image_receipt::Reason, native_shader::banks::ImageBanks};

struct Packet {
    plan: Arc<Plan>,
    validation: Validation,
    inputs: ImageBanks,
    words: usize,
}

/// One recent proven binding selection per stage. Queue handoffs move the
/// owner; the independent lookahead binding shadow starts without packets.
#[derive(Default)]
pub(in crate::native::replay) struct StagePackets {
    slots: Option<Box<[Option<Packet>; n::STAGE_COUNT]>>,
}

impl StagePackets {
    fn get(&self, stage: usize) -> Option<&Packet> {
        self.slots.as_ref()?[stage].as_ref()
    }

    fn insert(&mut self, stage: usize, packet: Packet) {
        self.slots
            .get_or_insert_with(|| Box::new(std::array::from_fn(|_| None)))[stage] = Some(packet);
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
    scene_checks: u64,
    scene_hits: u64,
    fallbacks: [u64; 3],
    plan_rejections: [u64; 5],
    ineligible: u64,
}

impl Counts {
    fn record(&mut self, result: Result<usize, Fallback>, scene: bool) {
        self.checks += 1;
        self.scene_checks += u64::from(scene);
        match result {
            Ok(words) => {
                self.resolutions_elided += 1;
                self.key_words_elided += words as u64;
                self.scene_hits += u64::from(scene);
            }
            Err(Fallback::NoPacket) => self.fallbacks[0] += 1,
            Err(Fallback::SourceOrPool) => self.fallbacks[1] += 1,
            Err(Fallback::BankOwner) => self.fallbacks[2] += 1,
            Err(Fallback::Plan(reason)) => self.plan_rejections[reason as usize] += 1,
        }
        if self.checks.is_power_of_two() {
            eprintln!(
                "nvn: queue image packets checks={} handle_passes_elided={} key_builds_elided={} key_words_elided={} scene_enabled_checks={} scene_enabled_hits={} fallbacks_cold_source_or_pool_bank={:?} rejected_definitions_mappings_null_race={:?} ineligible_slow_plans={}; current counter/null validation and all physical resource admission retained",
                self.checks,
                self.resolutions_elided,
                self.resolutions_elided,
                self.key_words_elided,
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
        self.active.images.stage_packets.insert(
            analysis.program.stage.nvn_index(),
            Packet {
                plan: plan.clone(),
                validation: validation.clone(),
                inputs: banks.image_inputs(),
                words: words.len(),
            },
        );
    }

    pub(super) fn borrow_native_image_packet(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        stage: n::Stage,
        banks: &mut Banks,
    ) -> Result<Option<(Arc<Plan>, Validation)>, Error> {
        let stage = stage.nvn_index();
        let scene = self.gpu.scene_enabled();
        let validation = self.check_native_image_packet(runtime, source, stage, banks)?;
        match validation {
            Ok(generation) => {
                let packet = self.active.images.stage_packets.slots.as_mut().unwrap()[stage]
                    .as_mut()
                    .unwrap();
                packet.validation.generation = generation;
                // A normal handle pass pins these same bytes. Do not let a
                // later bank acquisition silently select a different owner.
                banks.pin_image_inputs(&packet.inputs);
                banks.handle_recovery = Reason::NoFacts;
                self.native_image_plans
                    .packets
                    .record(Ok(packet.words), scene);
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
        runtime: &DeviceSession,
        source: &n::Source,
        stage: usize,
        banks: &Banks,
    ) -> Result<Result<Generation, Fallback>, Error> {
        let Some(packet) = self.active.images.stage_packets.get(stage) else {
            return Ok(Err(Fallback::NoPacket));
        };
        if !packet.validation.matches(self, source) {
            return Ok(Err(Fallback::SourceOrPool));
        }
        if !banks.image_inputs_match(self, &packet.inputs) {
            return Ok(Err(Fallback::BankOwner));
        }
        let generation = Generation::read(runtime)?;
        if let Some(reason) =
            generation.rejection(runtime, &packet.plan, packet.validation.generation)?
        {
            return Ok(Err(Fallback::Plan(reason)));
        }
        Ok(Ok(generation))
    }
}
