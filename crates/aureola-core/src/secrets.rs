//! The Gemini API key. It lives in Windows Credential Manager (per Windows user, encrypted by the
//! OS), never in the config file or the logs. `GEMINI_API_KEY` in the environment overrides it,
//! which is handy for scripts and CI.

use std::io;

use serde::{Deserialize, Serialize};

/// Environment variable that overrides the stored key.
pub const GEMINI_KEY_ENV: &str = "GEMINI_API_KEY";

/// Name of the entry in Credential Manager ("Windows Credentials" → "Generic Credentials").
pub const GEMINI_KEY_TARGET: &str = "Aureola/GeminiApiKey";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeySource {
    Environment,
    CredentialManager,
}

/// The key Aureola should use, and where it came from; `None` when there is none.
pub fn gemini_key() -> io::Result<Option<(String, KeySource)>> {
    if let Ok(value) = std::env::var(GEMINI_KEY_ENV) {
        let value = value.trim();
        if !value.is_empty() {
            return Ok(Some((value.to_string(), KeySource::Environment)));
        }
    }
    Ok(imp::read(GEMINI_KEY_TARGET)?.map(|key| (key, KeySource::CredentialManager)))
}

/// Other keys (Claude, OpenAI, DeepSeek) live in Credential Manager too, under their own names.
pub use imp::{delete, read, write};

/// Stores the key in Credential Manager, replacing any previous one.
pub fn set_gemini_key(key: &str) -> io::Result<()> {
    let key = key.trim();
    if key.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the key is empty"));
    }
    imp::write(GEMINI_KEY_TARGET, key)
}

/// Removes the stored key. `false` when there was none.
pub fn delete_gemini_key() -> io::Result<bool> {
    imp::delete(GEMINI_KEY_TARGET)
}

/// Whether pasted text could be a Gemini API key: one long word. Older keys start with `AIza`,
/// newer ones with other prefixes (such as `AQ.`), so the prefix is not checked.
pub fn plausible_gemini_key(key: &str) -> bool {
    let key = key.trim();
    key.len() >= 20 && !key.chars().any(char::is_whitespace)
}

/// Whether a pasted key belongs to Gemini rather than Claude, OpenAI or DeepSeek, whose keys all
/// start with `sk-`. Anything else is taken as a Gemini key, whatever its prefix.
pub fn is_gemini_key(key: &str) -> bool {
    !key.trim().starts_with("sk-")
}

/// A key shortened for display: `AIza…9xQk`.
pub fn mask(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 10 {
        return "…".repeat(3);
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

#[cfg(windows)]
mod imp {
    use std::io;

    use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn not_found(e: &io::Error) -> bool {
        e.raw_os_error() == Some(ERROR_NOT_FOUND as i32)
    }

    pub fn read(target: &str) -> io::Result<Option<String>> {
        let target = wide(target);
        let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `target` is NUL-terminated; on success Windows hands us a buffer we free below.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
        if ok == 0 {
            let e = io::Error::last_os_error();
            return if not_found(&e) { Ok(None) } else { Err(e) };
        }
        // SAFETY: `credential` is valid until CredFree; the blob is `CredentialBlobSize` bytes.
        let bytes = unsafe {
            let c = &*credential;
            let bytes = if c.CredentialBlob.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
            };
            CredFree(credential.cast());
            bytes
        };
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the stored key is not valid text"))
    }

    pub fn write(target: &str, secret: &str) -> io::Result<()> {
        let mut target = wide(target);
        let mut user = wide("Aureola");
        let mut blob = secret.as_bytes().to_vec();
        // SAFETY: an all-zero CREDENTIALW is a valid "empty" value; the pointers we set stay alive
        // until CredWriteW returns, and Windows copies what it needs.
        let ok = unsafe {
            let mut credential: CREDENTIALW = std::mem::zeroed();
            credential.Type = CRED_TYPE_GENERIC;
            credential.TargetName = target.as_mut_ptr();
            credential.UserName = user.as_mut_ptr();
            credential.CredentialBlobSize = blob.len() as u32;
            credential.CredentialBlob = blob.as_mut_ptr();
            credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
            CredWriteW(&credential, 0)
        };
        blob.fill(0);
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    pub fn delete(target: &str) -> io::Result<bool> {
        let target = wide(target);
        // SAFETY: `target` is NUL-terminated.
        let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok != 0 {
            return Ok(true);
        }
        let e = io::Error::last_os_error();
        if not_found(&e) { Ok(false) } else { Err(e) }
    }
}

#[cfg(not(windows))]
mod imp {
    //! No secure store outside Windows yet: only `GEMINI_API_KEY` works there.
    use std::io;

    pub fn read(_target: &str) -> io::Result<Option<String>> {
        Ok(None)
    }

    pub fn write(_target: &str, _secret: &str) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "set GEMINI_API_KEY instead"))
    }

    pub fn delete(_target: &str) -> io::Result<bool> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_key_but_sk_is_gemini() {
        assert!(is_gemini_key("AIzaSyD-1234567890abcd9xQk"));
        assert!(is_gemini_key("AQ.Ab8RN6Lz0123456789abcdefgh"));
        assert!(plausible_gemini_key("AQ.Ab8RN6Lz0123456789abcdefgh"));
        assert!(!is_gemini_key("sk-ant-api03-abc"));
        assert!(!is_gemini_key("sk-proj-abc"));
    }

    #[test]
    fn masks_keys() {
        assert_eq!(mask("AIzaSyD-1234567890abcd9xQk"), "AIza…9xQk");
        assert_eq!(mask("short"), "………");
    }

    #[cfg(windows)]
    #[test]
    fn credential_manager_round_trip() {
        // A throwaway entry, so the user's real key is never touched.
        let target = format!("Aureola/test-{}", std::process::id());
        assert_eq!(imp::read(&target).unwrap(), None);
        imp::write(&target, "secret-value").unwrap();
        assert_eq!(imp::read(&target).unwrap().as_deref(), Some("secret-value"));
        assert!(imp::delete(&target).unwrap());
        assert!(!imp::delete(&target).unwrap());
    }
}
