//! Build-script helpers for Halo's Windows executables.
//!
//! [`embed_manifest`] gives an executable the application manifest it needs. The tray menu (muda)
//! and Tauri import `TaskDialogIndirect`, which only Common Controls v6 exports. Without a manifest
//! that asks for v6, Windows loads v5 and refuses to start the program ("entry point not found",
//! `0xC0000139`).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The manifest every Halo executable gets: Common Controls v6, and Windows 10/11 behavior.
pub const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
        processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
</assembly>
"#;

/// Embeds [`MANIFEST`] into every executable of the calling package (binaries and test binaries).
/// Call it from `build.rs`; it does nothing when the target is not Windows.
///
/// - MSVC: the linker embeds it (`/MANIFEST:EMBED /MANIFESTINPUT`).
/// - GNU: MinGW's gcc always links its own `default-manifest.o`, and ld refuses to merge a second
///   manifest ("multiple non-default manifests"), so the first one wins and v6 is lost. Instead, the
///   manifest is compiled into a file of that same name, and `-B` makes gcc find it before the
///   toolchain's.
///
/// Packages built with `tauri-build` must turn its own manifest off
/// (`WindowsAttributes::new_without_app_manifest`), or MSVC sees two.
///
/// # Panics
///
/// When the manifest cannot be written or compiled: a build without it would not start.
pub fn embed_manifest() {
    println!("cargo:rerun-if-env-changed=WINDRES");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let manifest = out.join("halo.manifest");
    fs::write(&manifest, MANIFEST).expect("could not write the application manifest");

    match env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => {
            println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
            println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
        }
        Ok("gnu") => {
            compile_gnu(&out);
            println!("cargo:rustc-link-arg=-B{}/", out.display());
        }
        other => println!("cargo:warning=no application manifest for target env {other:?}"),
    }
}

/// Compiles the manifest into `out/default-manifest.o` with windres.
fn compile_gnu(out: &Path) {
    // `1 24` is resource id 1 (CREATEPROCESS_MANIFEST_RESOURCE_ID) of type RT_MANIFEST.
    fs::write(out.join("halo-manifest.rc"), "1 24 \"halo.manifest\"\n").expect("could not write the resource script");
    let windres = windres();
    let status = Command::new(&windres)
        .current_dir(out)
        .args(["--input", "halo-manifest.rc", "--output-format", "coff", "--output", "default-manifest.o"])
        .status()
        .unwrap_or_else(|e| panic!("could not run {windres} (part of MinGW; set WINDRES to its path): {e}"));
    assert!(status.success(), "{windres} failed to compile the application manifest ({status})");
}

/// `WINDRES`, else the target-prefixed windres when it exists, else `windres`.
fn windres() -> String {
    if let Ok(path) = env::var("WINDRES") {
        return path;
    }
    let prefixed = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x86_64-w64-mingw32-windres",
        Ok("x86") => "i686-w64-mingw32-windres",
        _ => "windres",
    };
    let found = Command::new(prefixed).arg("--version").output().is_ok_and(|o| o.status.success());
    if found { prefixed.to_string() } else { "windres".to_string() }
}
