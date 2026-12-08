fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    halo_build::embed_manifest();
}
