//! Ordered bound-buffer declarations. Only negative producer lookups can
//! move ahead of issue; live source selection and physical admission cannot.
use super::{Body, Executor, Range, Runtime};
use crate::native::{fast_map::FastMap, virtual_pool::Span};
use crate::{record::BufferRange, recording::Commands};

const COMMANDS: usize = 64;
const CONSUMERS: usize = 12;
const RANGES: usize = 96;

#[derive(Default)]
pub(super) struct AdmissionWindows {
    end: usize,
    first: usize,
    entries: Vec<Entry>,
    mapped: FastMap<(u64, u64), Span>,
    mapping: u64,
    publications: u64,
    image_owners: u64,
    pool_owners: u64,
    windows: u64,
    declarations: u64,
    unions: u64,
    covered: u64,
    later_command: u64,
    skipped: [u64; 3],
}

struct Entry {
    span: Span,
    publications_clear: bool,
    images_clear: bool,
    aliases_clear: bool,
}

#[derive(Default)]
pub(super) struct ClearGates {
    pub(super) publications: bool,
    pub(super) images: bool,
    pub(super) aliases: bool,
    pub(super) image_generation: u64,
    pub(super) pool_generation: u64,
}

fn direct(command: &Body) -> bool {
    matches!(
        command,
        Body::Draw(_) | Body::DrawIdx(_) | Body::Dispatch(_)
    )
}

// Dependencies use both coordinate spaces. Coalesce only ranges with the same
// backing and affine CPU alias, never enclosing a hole between declarations.
fn coordinate(span: Span) -> (u64, Option<u64>) {
    (
        span.serial,
        span.cpu_address.map(|address| address - span.offset),
    )
}

fn valid(span: Span) -> bool {
    span.size != 0
        && span.offset.checked_add(span.size).is_some()
        && span.cpu_address.is_none_or(|address| {
            address >= span.offset && address.checked_add(span.size).is_some()
        })
}

fn add(ranges: &mut FastMap<(u64, u64), ()>, range: Range) {
    if range.address != 0 && range.size != 0 && ranges.len() < RANGES {
        ranges.insert((range.address, range.size), ());
    }
}

fn buffer(range: BufferRange) -> Range {
    Range {
        address: range.address.value(),
        size: range.size,
    }
}

impl AdmissionWindows {
    pub(super) fn cut(&mut self) {
        self.end = 0;
        self.entries.clear();
        self.mapped.clear();
    }

    pub(super) fn observe(&mut self, cursor: usize, gates: [bool; 3]) {
        if gates == [false; 3] {
            return;
        }
        self.covered += 1;
        self.later_command += u64::from(cursor > self.first);
        for (total, skipped) in self.skipped.iter_mut().zip(gates) {
            *total += u64::from(skipped);
        }
        if self.covered.is_power_of_two() {
            eprintln!(
                "nvn: ordered replay admission windows={} declarations={} coalesced_spans={} covered={} after_first_command={} skipped_publication_image_alias_gates={:?}; negative dependencies only, live source and physical admission retained",
                self.windows,
                self.declarations,
                self.unions,
                self.covered,
                self.later_command,
                self.skipped,
            );
        }
    }
}

impl Executor {
    pub(super) fn open_admission_window(
        &mut self,
        runtime: &Runtime,
        commands: &Commands,
        cursor: usize,
        budget: usize,
        command: &Body,
    ) {
        if cursor < self.admission_windows.end {
            return;
        }
        self.admission_windows.cut();
        if !runtime.replay_recording || !direct(command) {
            return;
        }
        let end = commands.len().min(cursor + budget.min(COMMANDS));
        let mut at = cursor + 1;
        let mut consumers = 1;
        let mut ranges = FastMap::default();
        let mut rebound = 0;
        // A separate declaration cursor interprets only immutable buffer
        // setters. Their actual register writes still belong to replay.
        while at < end && consumers < CONSUMERS && ranges.len() < RANGES {
            if let Some((registers, count, _)) = commands.register_run(at, end - at) {
                for binding in &registers.buffers {
                    add(&mut ranges, buffer(binding.range));
                }
                if let Some(graphics) = &registers.graphics {
                    for range in graphics.vertices.into_iter().flatten() {
                        add(&mut ranges, buffer(range));
                    }
                }
                at += count;
            } else {
                match commands.get(at) {
                    Some(Body::BindProgram(binding)) => rebound |= binding.stages,
                    Some(Body::SetRt(_) | Body::BindVrsImage(_)) => {}
                    Some(body) if direct(body) => consumers += 1,
                    _ => break,
                }
                at += 1;
            }
        }
        let window = &mut self.admission_windows;
        window.first = cursor;
        window.end = at;
        if consumers < 2 {
            return;
        }
        let mut timing = super::phase_profile::Span::begin("ordered-input-screen", "bound-ranges");
        for (stage, program) in self.graphics.bound_programs().into_iter().enumerate() {
            if program.is_some() || rebound & (1 << stage) != 0 {
                for range in self.ubos[stage].iter().chain(&self.ssbos[stage]) {
                    add(&mut ranges, *range);
                }
            }
        }
        for range in self.graphics.bound_vertices() {
            add(&mut ranges, buffer(*range));
        }
        if ranges.is_empty() {
            return;
        }
        let declarations = runtime.queued_buffer_declarations();
        let Ok(catalog) = runtime.pool_catalog() else {
            return;
        };
        timing.advance("mapping");
        window.mapping = catalog.mapping_generation();
        let mut spans = Vec::with_capacity(ranges.len());
        for (address, size) in ranges.into_keys() {
            let range = Range { address, size };
            if let Some(span) = declarations
                .as_ref()
                .and_then(|rows| rows.span(window.mapping, range))
                .or_else(|| {
                    catalog
                        .probe_range(address, size)
                        .ok()
                        .flatten()?
                        .single_span()
                })
                .filter(|&span| valid(span))
            {
                spans.push(span);
                window.mapped.insert((address, size), span);
            }
        }
        drop(catalog);
        if spans.is_empty() {
            return;
        }
        window.declarations += spans.len() as u64;
        timing.advance("physical-union");
        spans.sort_unstable_by_key(|&span| (coordinate(span), span.offset));
        spans.dedup_by(|next, prev| {
            if coordinate(*prev) != coordinate(*next) || prev.offset + prev.size < next.offset {
                return false;
            }
            let end = (prev.offset + prev.size).max(next.offset + next.size);
            prev.size = end - prev.offset;
            true
        });
        timing.advance("producer-screen");
        let Ok((publications, admitted)) = runtime.screen_buffer_input_dependencies(&spans) else {
            // Prediction never reports an error from a later operand.
            return;
        };
        window.publications = publications;
        window.image_owners = self.texture_residents.additions();
        window.pool_owners = self.pools.additions();
        window.windows += 1;
        window.unions += spans.len() as u64;
        timing.advance("image-and-alias-screen");
        window.entries.extend(
            spans
                .into_iter()
                .zip(admitted)
                .map(|(span, publications_clear)| Entry {
                    span,
                    publications_clear,
                    images_clear: !self
                        .texture_residents
                        .has_overlap(std::slice::from_ref(&span)),
                    aliases_clear: !self.pools.has_distinct_alias(span),
                }),
        );
    }

    // This is geometry only, selected under the caller's current catalogue
    // loan. Rebindings and later source changes never confer read authority.
    pub(super) fn declared_buffer_span(&self, mapping: u64, range: Range) -> Option<Span> {
        let window = &self.admission_windows;
        if window.mapping != mapping
            || !self
                .command_cursor
                .is_some_and(|(_, _, at)| (window.first..window.end).contains(&at))
        {
            return None;
        }
        window.mapped.get(&(range.address, range.size)).copied()
    }

    pub(super) fn clear_source_gates(&self, runtime: &Runtime, span: Span) -> ClearGates {
        let window = &self.admission_windows;
        if window.entries.is_empty()
            || !runtime.replay_recording
            || !self
                .command_cursor
                .is_some_and(|(_, _, at)| (window.first..window.end).contains(&at))
            || !valid(span)
        {
            return ClearGates::default();
        }
        let key = coordinate(span);
        let at = window.entries.partition_point(|entry| {
            (coordinate(entry.span), entry.span.offset) <= (key, span.offset)
        });
        let Some(entry) = at.checked_sub(1).and_then(|at| window.entries.get(at)) else {
            return ClearGates::default();
        };
        // This is the *currently resolved* span, not the declaration's
        // mapping. A remap need not invalidate unrelated physical negatives.
        if coordinate(entry.span) != key
            || span.offset + span.size > entry.span.offset + entry.span.size
        {
            return ClearGates::default();
        }
        ClearGates {
            publications: entry.publications_clear
                && window.publications == runtime.input_dependency_generation(),
            images: entry.images_clear,
            aliases: entry.aliases_clear,
            image_generation: window.image_owners,
            pool_generation: window.pool_owners,
        }
    }
}
