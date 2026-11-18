//! Consecutive observed early-lookup word classes; raw values stay private.
use super::super::super::handles::Word;

pub(super) const LIMIT: usize = 64;

pub(super) struct Words {
    previous: [Word; LIMIT],
    previous_len: Option<usize>,
    observations: u64,
    oversized: u64,
    finite: u64,
    unpaired: u64,
    equal: u64,
    changed: u64,
    length_changes: u64,
    known_value_changes: u64,
    texture_bits_changes: u64,
    sampler_bits_changes: u64,
    class_changes: u64,
    all_one_known: u64,
    last_classes: [u64; 3],
}

impl Default for Words {
    fn default() -> Self {
        Self {
            previous: std::array::from_fn(|_| Word::Unavailable),
            previous_len: None,
            observations: 0,
            oversized: 0,
            finite: 0,
            unpaired: 0,
            equal: 0,
            changed: 0,
            length_changes: 0,
            known_value_changes: 0,
            texture_bits_changes: 0,
            sampler_bits_changes: 0,
            class_changes: 0,
            all_one_known: 0,
            last_classes: [0; 3],
        }
    }
}

impl Words {
    pub(super) fn observe(&mut self, words: &[Word]) {
        self.observations += 1;
        if words.iter().any(|word| matches!(word, Word::Finite(_))) {
            // This fixed-size classifier does not retain variable-size sets.
            // The separately charged exact journal key still compares them.
            self.finite += 1;
            self.previous_len = None;
            return;
        }
        if words.len() > LIMIT {
            self.oversized += 1;
            // A later complete vector has no observed immediate predecessor.
            self.previous_len = None;
            return;
        }
        self.last_classes = [0; 3];
        for word in words {
            self.last_classes[match word {
                Word::Known(_) => 0,
                Word::Unavailable => 1,
                Word::Opaque => 2,
                Word::Finite(_) => unreachable!("finite vectors are counted separately"),
            }] += 1;
        }
        if let Some(&Word::Known(value)) = words.first() {
            self.all_one_known += u64::from(words.iter().all(|word| *word == Word::Known(value)));
        }
        if let Some(length) = self.previous_len {
            if length != words.len() {
                self.changed += 1;
                self.length_changes += 1;
                // Position-to-use correspondence is unknown across length changes.
            } else {
                let previous = &self.previous[..length];
                self.equal += u64::from(previous == words);
                self.changed += u64::from(previous != words);
                let (mut known, mut texture, mut sampler, mut class) = (false, false, false, false);
                for (old, new) in previous.iter().zip(words) {
                    match (old, new) {
                        (Word::Known(a), Word::Known(b)) => {
                            known |= a != b;
                            texture |= a & 0xfffff != b & 0xfffff;
                            sampler |= a >> 20 != b >> 20;
                        }
                        (Word::Unavailable, Word::Unavailable) | (Word::Opaque, Word::Opaque) => {}
                        _ => class = true,
                    }
                }
                self.known_value_changes += u64::from(known);
                self.texture_bits_changes += u64::from(texture);
                self.sampler_bits_changes += u64::from(sampler);
                self.class_changes += u64::from(class);
            }
        } else {
            self.unpaired += 1;
        }
        self.previous[..words.len()].clone_from_slice(words);
        self.previous_len = Some(words.len());
    }

    pub(super) fn report(&self, source: &str) {
        eprintln!(
            "nvn.image_plan_words source={source} observations={} complete={} oversized={} finite_vectors={} unpaired={} equal_vectors={} changed_vectors={} length_changes={} known_value_changes={} texture_low20_changes={} sampler_high12_changes={} authority_class_changes={} all_one_known={} last_complete_len={:?} last_complete_known_unavailable_opaque={:?} counts_are_lookup_steps=true scope=consecutive-observed-early-lookups raw_values=false",
            self.observations,
            self.observations - self.oversized - self.finite,
            self.oversized,
            self.finite,
            self.unpaired,
            self.equal,
            self.changed,
            self.length_changes,
            self.known_value_changes,
            self.texture_bits_changes,
            self.sampler_bits_changes,
            self.class_changes,
            self.all_one_known,
            self.previous_len,
            self.previous_len.map(|_| self.last_classes),
        );
    }
}
