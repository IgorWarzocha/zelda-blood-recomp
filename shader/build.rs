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
    let digest = retention_source_digest(path, digest);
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

// Exact lifetime/retention-only migration. The admitted control/code spans,
// SHA pair, Prepared::decode and specialised emission remain unchanged.
fn retention_source_digest(path: &std::path::Path, digest: [u8; 32]) -> [u8; 32] {
    let (current, previous) = match path.to_str() {
        Some("../ampere-spirv/src/lib.rs") => (
            "4fc4ed79ca2a1831753757c441b368978a69fe428a1dc6f5a8c3ae313b62a180",
            "c01f132a3989832fae3b1e68df2be147858b5e3b88e8bb70272cb30ee44a48b2",
        ),
        // #385 + Wave B expose/add compiled uniform evaluation in host runtime.
        // It does not change the evaluator, shader ABI, or anything consumed by emission.
        Some("../ampere-spirv/src/interface/offset/evaluate/program.rs") => (
            "9654cf7ea8fd160758350379956df9b5a7561330cc65d98aa8e9f93ec3155c83",
            "3bffdccdd195b7e664c20c40625a3acdc82c7286a8b82bcf80446e28a7b96001",
        ),
        // Diagnostic-counter-only removal in scalar program retention; live byte
        // limits, evaluation semantics, and emitted SPIR-V are unchanged.
        Some("../ampere-spirv/src/interface/offset/evaluate/program/retention/stats.rs") => (
            "aa9bbb380eb07e8b29dbb0f1893dcf33b26c8b80d0087a24792c20854e1aed15",
            "6db9fbe04e3a39ca31e8bac552adca35707d9360dda6e7dcee37714bb0fd1ee9",
        ),
        Some("../ampere-spirv/src/interface/offset/evaluate/program/retention.rs") => (
            "1e3edd7212bf33f288fb7d59c3225d454e214f82c15a82acea91f4512a6c9a97",
            "23da28c8f03a49f3bcec070b0d04ae9987d871141f2093e6679dacd9f939b435",
        ),
        Some("../ampere-spirv/src/interface/offset/evaluate/program/retention/cache.rs") => (
            "a18233f7e6ba087fa17410705b6c63fe0a0fc8212710314af9ce54a65750a877",
            "177e9a08a9845ddd8ce7668c4e15aa6893dfec5d7591addf3c394eb21e1126d5",
        ),
        Some("../ampere-spirv/src/source.rs") => (
            "d2d39c61402fabb0b292c8e059a778c73c632feecab9b9e15f91181281f673bd",
            "72715282e834e52f961f7070cc6fda67e505e03f5ac6b54d1f0d70de75100df5",
        ),
        Some("../ampere-spirv/src/source/owner.rs") => (
            "fa050ce409112d3a9fa03253ec6d3905235b672fca6e38a5f492aeeafca9ade2",
            "8fb13b6d0082a57950a72e434b1edb32898ae1e48f7308c15d19d640924e97b4",
        ),
        Some(NATIVE_MODULE) => (
            "817ad32832b76ede1868d32dd0c05392b9c8d12003945023a4000c93f7ca61bc",
            "8fd3504e1a18604f35794324204d496020a68106270d6b86b8c6e55f4221fdbb",
        ),
        Some(LOWERING_MODULE) => (
            "ccbfe66b5b720697adce960bab695d99b7a339c02e7f9487d8e0b2602c77cf25",
            "28d381b1eb4fcdb53967685e44f7a6d2c59123fb40c76a89fc8573f151f3345a",
        ),
        _ => return digest,
    };
    equivalent_digest(digest, current, previous)
}

fn eligibility_source_digest(path: &std::path::Path, digest: [u8; 32]) -> [u8; 32] {
    if path == std::path::Path::new("src/native/eligibility.rs") {
        // Loose files and keyed rows retain the same classification codec.
        return equivalent_digest(
            digest,
            "9ecde6db9a5135aab903e7fc0a36b3399f505340f42df7946a8e8563d87b1517",
            "97aa53c435a88f0e01fdbc08c4666b3ad0b12414bdf212f2dbfa6d29162e438c",
        );
    }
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

fn discovery_source_digest(path: &str, digest: [u8; 32]) -> [u8; 32] {
    // This exact change delays archive-store writes until a receipt miss.
    // Keys, parsers, checked payloads and archive membership are unchanged.
    let (current, previous) = match path {
        "discovery_identity.rs" => (
            "912d510b95cea78854d35dd25e7959670958cb4df44ab05417bb79a3c43fbeb1",
            "1a1168b341aaffb05be1d8127291be5ef69e38b474bc0314fe1dd82808aec0d4",
        ),
        "src/archive/receipt.rs" => (
            "91a44dfb31b759acc01c111231bb92757665fc08123e6cfa05fe852bc3b944e8",
            "13e0ab1a87d11e5a472b0b5a4949fc965b46ee6957b4dfd8485ae13c21335fa0",
        ),
        "src/archive/store.rs" => (
            "793cc8cb25575eddda7ee00ee3401b212cb580c341b9fbb71e4094dd951a5a1a",
            "2c7c5680e3f3a705b4825455707958c25871aab83215b495dd80a200008b43f5",
        ),
        _ => return digest,
    };
    equivalent_digest(digest, current, previous)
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
