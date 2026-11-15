mod discovery_identity;
mod eligibility_identity;
mod native_identity;
#[path = "src/sha256.rs"]
mod sha256;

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
