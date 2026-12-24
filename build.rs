use embed_manifest::{embed_manifest, new_manifest};

fn main() {
    // The default manifest runs as the normal user (no admin prompt), turns on
    // the modern Windows controls and keeps text sharp on scaled screens.
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest(new_manifest("MatchReady")).expect("could not embed the manifest");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
