fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    halo_build::embed_app_resources(&halo_build::AppResources {
        icon: "icons/icon.ico",
        name: "Halo",
        file_name: "Halo.exe",
    });
}
