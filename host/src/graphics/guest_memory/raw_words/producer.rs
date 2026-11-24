//! Derive known values from the actual ordered producer, never from an address guess.
use super::*;

impl Words {
    pub fn record(
        &mut self,
        accepted: &Self,
        receipt: &RawProducer,
        dst: Range<u64>,
        event_value: Option<u32>,
    ) {
        let original = receipt.destination();
        let span = dst.start.max(original.start)..dst.end.min(original.end);
        if span.start >= span.end {
            return;
        }
        match receipt {
            RawProducer::Event { .. } => {
                // The operation has already invalidated every actual write.
                // A whole unknown ADD retains its own completion identity,
                // but cannot lend any predicted byte value or old proof.
                if let Some(word) = event_value {
                    let mut view = View::new(Source::Repeat(word.to_le_bytes()), original.start);
                    if span == *original {
                        view.event = Some(Arc::new(EventProof::new(original.start, Some(word))));
                    }
                    self.0.set(span, Some(view));
                } else if span == *original {
                    let mut view = View::new(Source::UnknownEvent, original.start);
                    view.event = Some(Arc::new(EventProof::new(original.start, None)));
                    self.0.set(span, Some(view));
                }
            }
            RawProducer::Fill { word, .. } => self.0.set(
                span,
                Some(View::new(
                    Source::Repeat(word.to_le_bytes()),
                    original.start,
                )),
            ),
            RawProducer::Copy {
                src,
                upload: Some(upload),
                ..
            } => {
                debug_assert_eq!(src.end - src.start, original.end - original.start);
                self.0.set(
                    span,
                    Some(View::new(
                        Source::Bytes {
                            upload: Some(upload.clone()),
                            original: None,
                            small: SmallSeed::NotSmall,
                        },
                        original.start,
                    )),
                );
            }
            RawProducer::Copy { src, .. } => {
                let source = src.start + (span.start - original.start);
                let mut copies = Vec::new();
                accepted.0.visible(
                    &self.0,
                    source..source + (span.end - span.start),
                    |part, view| {
                        if let Some(view) = view {
                            let mut view = view.clone();
                            // A copy has a different physical producer from its source event.
                            view.event = None;
                            view.delta = view.delta.wrapping_add(source.wrapping_sub(span.start));
                            copies.push((
                                span.start + (part.start - source)
                                    ..span.start + (part.end - source),
                                Some(view),
                            ));
                        }
                    },
                );
                self.invalidate(span);
                for (dst, view) in copies {
                    self.0.set(dst, view);
                }
            }
        }
    }
}
