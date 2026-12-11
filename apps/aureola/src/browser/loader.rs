//! Finds the WebView2 engine Windows already has (the "Evergreen" runtime that comes with Windows
//! 11) and starts it, without Microsoft's `WebView2Loader.dll`: Aureola stays one `.exe`. This does
//! what that loader does: read where the runtime is from the registry, load its
//! `EmbeddedBrowserWebView.dll`, and call the entry point the loader calls.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use webview2_com::CoreWebView2EnvironmentOptions;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler, ICoreWebView2EnvironmentOptions,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_core::{HRESULT, Interface, PCWSTR, s};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY};

/// The runtime's id in EdgeUpdate.
const RUNTIME: &str = r"Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";

#[cfg(target_arch = "x86_64")]
const ARCH: &str = "x64";
#[cfg(target_arch = "aarch64")]
const ARCH: &str = "arm64";
#[cfg(target_arch = "x86")]
const ARCH: &str = "x86";

/// `CreateWebViewEnvironmentWithOptionsInternal(checkRunningInstance, runtimeType, userDataFolder,
/// options, handler)`; runtime type 0 is the installed runtime.
type CreateEnvironment = unsafe extern "system" fn(i32, i32, PCWSTR, *mut c_void, *mut c_void) -> HRESULT;

/// Starts the engine with its profile (cookies, sign-ins) in `profile`; `handler` gets the
/// environment on this thread's message loop.
pub fn create_environment(
    profile: &Path,
    handler: &ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler,
) -> Result<(), String> {
    let dll = engine().ok_or(
        "o motor de páginas do Windows (WebView2) não está instalado; instale o \"Microsoft Edge WebView2 Runtime\" \
         e abra a Auréola de novo",
    )?;
    let wide = |path: &Path| path.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (dll_name, profile) = (wide(&dll), wide(profile));
    let options: ICoreWebView2EnvironmentOptions = CoreWebView2EnvironmentOptions::default().into();
    // SAFETY: the strings are NUL-terminated and live across the calls; the module stays loaded
    // for the life of the process (never freed), so the function pointer stays valid; the
    // pointers passed are live COM objects that the engine AddRefs if it keeps them.
    unsafe {
        let module = LoadLibraryW(PCWSTR(dll_name.as_ptr())).map_err(|e| format!("WebView2: {e}"))?;
        let entry = GetProcAddress(module, s!("CreateWebViewEnvironmentWithOptionsInternal"))
            .ok_or("WebView2: this engine version is not supported")?;
        let create: CreateEnvironment = std::mem::transmute(entry);
        create(1, 0, PCWSTR(profile.as_ptr()), options.as_raw(), handler.as_raw())
            .ok()
            .map_err(|e| format!("WebView2: {e}"))
    }
}

/// `EmbeddedBrowserWebView.dll` of the newest installed runtime.
fn engine() -> Option<PathBuf> {
    let from_registry = [(HKEY_LOCAL_MACHINE, KEY_READ | KEY_WOW64_32KEY), (HKEY_CURRENT_USER, KEY_READ)]
        .into_iter()
        .filter_map(|(hive, flags)| {
            let key = RegKey::predef(hive).open_subkey_with_flags(RUNTIME, flags).ok()?;
            let location: String = key.get_value("location").ok()?;
            let version: String = key.get_value("pv").ok()?;
            Some(Path::new(&location).join(version))
        });
    // Without the registry entries: the newest version folder where the runtime normally lives.
    let from_disk = ["ProgramFiles(x86)", "ProgramFiles"].into_iter().filter_map(|var| {
        let root = PathBuf::from(std::env::var_os(var)?).join(r"Microsoft\EdgeWebView\Application");
        std::fs::read_dir(root)
            .ok()?
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| path.file_name().and_then(|n| n.to_str()).is_some_and(|n| version_key(n).is_some()))
            .max_by_key(|path| path.file_name().and_then(|n| n.to_str()).and_then(version_key))
    });
    from_registry
        .chain(from_disk)
        .map(|folder| folder.join("EBWebView").join(ARCH).join("EmbeddedBrowserWebView.dll"))
        .find(|dll| dll.is_file())
}

/// "158.0.4370.61" as numbers, to find the newest.
fn version_key(name: &str) -> Option<Vec<u32>> {
    let parts: Option<Vec<u32>> = name.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| p.len() == 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(version_key("158.0.4370.61") > version_key("99.0.9999.1"));
        assert_eq!(version_key("Installer"), None);
        assert_eq!(version_key("1.2.3"), None);
    }
}
