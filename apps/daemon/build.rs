fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The tray menu imports TaskDialogIndirect: without this manifest the daemon cannot start.
    halo_build::embed_manifest();
}
