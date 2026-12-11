fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    aureola_build::embed_app_resources(&aureola_build::AppResources {
        icon: "icons/icon.ico",
        name: "Aureola",
        file_name: "Aureola.exe",
    });
}
