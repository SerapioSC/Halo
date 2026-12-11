//! Build-script helpers for Aureola's Windows executables.
//!
//! [`embed_manifest`] gives an executable the application manifest it needs: Common Controls v6
//! (anything that imports `TaskDialogIndirect`, such as native message boxes, fails to start
//! without it: "entry point not found", `0xC0000139`) and Windows 10/11 behavior.
//! [`embed_app_resources`] adds the icon and the name Explorer and Task Manager show.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The manifest every Aureola executable gets: Common Controls v6, and Windows 10/11 behavior.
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
/// # Panics
///
/// When the manifest cannot be written or compiled: a build without it would not start.
pub fn embed_manifest() {
    embed(None);
}

/// What an app's executable shows in Explorer, shortcuts, the taskbar and Task Manager.
pub struct AppResources<'a> {
    /// `.ico` file, relative to the package (the calling crate's folder).
    pub icon: &'a str,
    /// The name Task Manager and Explorer show, e.g. "Aureola".
    pub name: &'a str,
    /// The executable's file name, e.g. "Aureola.exe".
    pub file_name: &'a str,
}

/// [`embed_manifest`] plus an icon and version information (name, version). The icon and version
/// are only embedded with the GNU toolchain (windres); MSVC builds get the manifest alone.
pub fn embed_app_resources(app: &AppResources) {
    println!("cargo:rerun-if-changed={}", app.icon);
    embed(Some(app));
}

fn embed(app: Option<&AppResources>) {
    println!("cargo:rerun-if-env-changed=WINDRES");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let manifest = out.join("aureola.manifest");
    fs::write(&manifest, MANIFEST).expect("could not write the application manifest");

    match env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => {
            println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
            println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
        }
        Ok("gnu") => {
            compile_gnu(&out, app);
            println!("cargo:rustc-link-arg=-B{}/", out.display());
        }
        other => println!("cargo:warning=no application manifest for target env {other:?}"),
    }
}

/// The resource script for an app: its icon (id 1, the one Windows shows for the file) and a
/// version block.
fn app_script(app: &AppResources) -> String {
    let dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo"));
    let icon = dir.join(app.icon).display().to_string().replace('\\', "/");
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let numbers: Vec<u32> = version.split(['.', '-', '+']).take(3).map(|n| n.parse().unwrap_or(0)).collect();
    let [major, minor, patch] = [0, 1, 2].map(|i| numbers.get(i).copied().unwrap_or(0));
    format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "{name}"
      VALUE "ProductName", "{name}"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
      VALUE "OriginalFilename", "{file}"
      VALUE "InternalName", "{name}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        name = app.name,
        file = app.file_name,
    )
}

/// Compiles the manifest (and the app's resources) into `out/default-manifest.o` with windres.
fn compile_gnu(out: &Path, app: Option<&AppResources>) {
    // `1 24` is resource id 1 (CREATEPROCESS_MANIFEST_RESOURCE_ID) of type RT_MANIFEST.
    let mut script = String::from("1 24 \"aureola.manifest\"\n");
    if let Some(app) = app {
        script.push_str(&app_script(app));
    }
    fs::write(out.join("aureola-manifest.rc"), script).expect("could not write the resource script");
    let windres = windres();
    let status = Command::new(&windres)
        .current_dir(out)
        .args(["--input", "aureola-manifest.rc", "--output-format", "coff", "--output", "default-manifest.o"])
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
