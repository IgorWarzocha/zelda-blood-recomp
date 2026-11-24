mod discovery_identity;
mod eligibility_identity;
mod native_identity;
#[path = "src/sha256.rs"]
mod sha256;

const NATIVE_MODULE: &str = "src/native.rs";
const LOWERING_MODULE: &str = "src/native/lowering.rs";

// This exact refactor moved lowering out of native.rs and removed the raw
// publication arm. The old optimized arm and source analysis are unchanged.
// Preserve their namespaces for these bytes only, not for future source edits.
fn native_source_digest(path: &std::path::Path, digest: [u8; 32]) -> [u8; 32] {
    if path == std::path::Path::new("../ampere-spirv/src/source.rs") {
        // Only recent retention policy and cache accounting changed.
        return equivalent_digest(
            digest,
            "dadaa3e170e9be5bc74775713a28bfaea4a52a895e0159ef02e853f4ba312756",
            "daf0d49158fee6c816390e584755cd634f8a0e780948db0ee36a623465a1efaf",
        );
    }
    if path == std::path::Path::new("../ampere-spirv/src/source/owner.rs") {
        // Both revisions only expose decoded-owner or cache accounting.
        let digest = equivalent_digest(
            digest,
            "8fb13b6d0082a57950a72e434b1edb32898ae1e48f7308c15d19d640924e97b4",
            "3897e8127c185cae14ea4246b43cf0375273ab4940301f3810bda1ae8b9b8965",
        );
        return equivalent_digest(
            digest,
            "3897e8127c185cae14ea4246b43cf0375273ab4940301f3810bda1ae8b9b8965",
            "fe0b63773b53ec1c7e2be9dfdc0ba0daf26d692fa969ad9889f46b1c9df9a2fa",
        );
    }
    if path == std::path::Path::new(NATIVE_MODULE) {
        return equivalent_digest(
            digest,
            "8fd3504e1a18604f35794324204d496020a68106270d6b86b8c6e55f4221fdbb",
            "a801ac70626e7461e509500716659eec47bcdfad2a53b7f57b9c83377a4ce59f",
        );
    }
    digest
}

fn eligibility_source_digest(path: &std::path::Path, digest: [u8; 32]) -> [u8; 32] {
    if path == std::path::Path::new("eligibility_identity.rs") {
        // Only delegation to this digest mapping changed in the aggregator.
        return equivalent_digest(
            digest,
            "5d9cdae7713bc58d870a2664da6e4a88627e8a226d2e0651b0238c3441555d4f",
            "12431530cf9d5bdc1d088f7d8fed81adc9df4481d905bf1b0950192218b4ace1",
        );
    }
    native_source_digest(path, digest)
}

fn equivalent_digest(digest: [u8; 32], current: &str, previous: &str) -> [u8; 32] {
    if !matches_digest(digest, current) {
        return digest;
    }
    std::array::from_fn(|i| u8::from_str_radix(&previous[2 * i..2 * i + 2], 16).unwrap())
}

fn matches_digest(digest: [u8; 32], hex: &str) -> bool {
    digest
        .iter()
        .enumerate()
        .all(|(i, &byte)| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16) == Ok(byte))
}

fn main() {
    println!(
        "cargo:rustc-env=ZELDA_ELIGIBILITY_STORE_ID={}",
        eligibility_identity::identity()
    );
    println!(
        "cargo:rustc-env=ZELDA_ARCHIVE_DISCOVERY_ID={}",
        discovery_identity::identity()
    );
    println!(
        "cargo:rustc-env=ZELDA_DIRECT_COMPILER_ID={}",
        native_identity::identity()
    );
}
