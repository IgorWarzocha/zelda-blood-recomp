//! Cumulative construction and consumption counts, not device execution proof.
use std::sync::atomic::{AtomicU64, Ordering};

pub(in crate::graphics::guest_shaders::descriptors) enum Count {
    Captures,
    KnownPairs,
    OpaqueUses,
    DecodedVariants,
    Unions,
    ViewProducts,
    ViewRows,
    ViewClasses,
    ViewChecks,
    QualificationLoans,
    CatalogueLoans,
}
static COUNTERS: [AtomicU64; 11] = [const { AtomicU64::new(0) }; 11];

pub(in crate::graphics::guest_shaders::descriptors) fn add(counter: Count, value: usize) {
    COUNTERS[counter as usize].fetch_add(value as u64, Ordering::Relaxed);
}

pub(in crate::graphics::guest_shaders) fn totals() -> impl std::fmt::Display {
    struct Totals;
    impl std::fmt::Display for Totals {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let [
                captures,
                known,
                opaque,
                decoded,
                unions,
                products,
                rows,
                classes,
                checks,
                loans,
                catalogue_loans,
            ] = std::array::from_fn(|i| COUNTERS[i].load(Ordering::Relaxed));
            write!(
                f,
                "sampler_captures={captures} sampler_known_pairs={known} sampler_opaque_uses={opaque} sampler_decoded_variants={decoded} sampler_union_products={unions} sampler_view_products={products} sampler_view_rows={rows} sampler_view_classes={classes} sampler_view_checks={checks} sampler_qualification_loans={loans} sampler_catalogue_loans={catalogue_loans}"
            )
        }
    }
    Totals
}
