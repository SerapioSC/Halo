fn main() {
    // Halo's own manifest (Common Controls v6) instead of Tauri's: see halo_build::embed_manifest.
    let windows = tauri_build::WindowsAttributes::new_without_app_manifest();
    tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows)).expect("tauri-build failed");
    halo_build::embed_manifest();
}
