//! Deleting means the Recycle Bin, never a permanent delete; and taking things back out of it for
//! `undo`.
//!
//! The bin keeps each item as `$R…` (the item itself) next to `$I…` (where it came from) in
//! `<drive>\$Recycle.Bin\<user SID>\`. Aureola notes both when it deletes, so undo can move the item
//! straight back.

use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
use windows_sys::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW,
    SHFileOperationW,
};

use crate::ToolError;

/// Where a deleted item sits in the bin, when it could be found.
#[derive(Debug, Default)]
pub struct InBin {
    pub bin: Option<PathBuf>,
    pub info: Option<PathBuf>,
}

/// Sends `path` (absolute; a file or a folder) to the Recycle Bin.
pub fn recycle(path: &Path) -> Result<InBin, ToolError> {
    let root = drive_root(path).ok_or_else(|| ToolError(format!("{} is not on a drive", path.display())))?;
    if !has_bin(&root) {
        return Err(ToolError(format!(
            "{} is on a drive without a Recycle Bin (removable or network), so deleting it would be permanent; \
             Aureola does not do that. Tell the user to delete it themselves if they want to.",
            path.display()
        )));
    }
    let before = info_files(&root);

    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    // SAFETY: a zeroed SHFILEOPSTRUCTW is valid (no window, no names); `from` is double-NUL
    // terminated and outlives the call.
    let (code, aborted) = unsafe {
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        // Silent, except that Windows still warns (and asks) if the item is too big for the bin.
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING) as _;
        let code = SHFileOperationW(&mut op);
        (code, op.fAnyOperationsAborted != 0)
    };
    if aborted {
        return Err(ToolError(format!("deleting {} was cancelled", path.display())));
    }
    if code != 0 || path.exists() {
        return Err(ToolError(format!(
            "Windows could not move {} to the Recycle Bin (code {code:#x}); it may be open in another app",
            path.display()
        )));
    }

    let wanted = path.to_string_lossy().to_lowercase();
    let found = info_files(&root).into_iter().filter(|info| !before.contains(info)).find(|info| {
        fs::read(info).ok().and_then(|bytes| original_path(&bytes)).is_some_and(|p| p.to_lowercase() == wanted)
    });
    Ok(match found {
        Some(info) => InBin { bin: Some(item_for(&info)), info: Some(info) },
        None => InBin::default(),
    })
}

/// Moves an item from the bin back to `to`.
pub fn restore(bin: &Path, info: Option<&Path>, to: &Path) -> Result<(), ToolError> {
    if to.exists() {
        return Err(ToolError(format!("something is already at {}; move it away first", to.display())));
    }
    if !bin.exists() {
        return Err(ToolError(format!(
            "{} is no longer in the Recycle Bin (it may have been emptied or restored already)",
            to.display()
        )));
    }
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(bin, to).map_err(|e| ToolError(format!("could not restore {}: {e}", to.display())))?;
    if let Some(info) = info {
        let _ = fs::remove_file(info);
    }
    Ok(())
}

fn drive_root(path: &Path) -> Option<PathBuf> {
    match path.components().next()? {
        Component::Prefix(prefix) => Some(PathBuf::from(format!("{}\\", prefix.as_os_str().to_string_lossy()))),
        _ => None,
    }
}

/// Only fixed drives have a Recycle Bin; on the others a "delete" is permanent.
fn has_bin(root: &Path) -> bool {
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` is NUL-terminated.
    // DRIVE_FIXED
    unsafe { GetDriveTypeW(wide.as_ptr()) == 3 }
}

/// Every `$I…` record this user can see in the drive's bin.
fn info_files(root: &Path) -> Vec<PathBuf> {
    let Ok(users) = fs::read_dir(root.join("$Recycle.Bin")) else { return Vec::new() };
    users
        .filter_map(Result::ok)
        .filter_map(|user| fs::read_dir(user.path()).ok())
        .flat_map(|items| items.filter_map(Result::ok).map(|item| item.path()))
        .filter(|item| item.file_name().is_some_and(|n| n.to_string_lossy().starts_with("$I")))
        .collect()
}

/// `$IABC123.txt` → `$RABC123.txt`, next to it.
fn item_for(info: &Path) -> PathBuf {
    let name = info.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    info.with_file_name(format!("$R{}", name.strip_prefix("$I").unwrap_or(&name)))
}

/// The original path in a `$I` record: version 1 (a fixed 260-character field) or version 2
/// (a length, then the path).
fn original_path(bytes: &[u8]) -> Option<String> {
    let version = u64::from_le_bytes(bytes.get(0..8)?.try_into().ok()?);
    let units: Vec<u16> = match version {
        1 => bytes.get(24..24 + 520)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect(),
        2 => {
            let len = u32::from_le_bytes(bytes.get(24..28)?.try_into().ok()?) as usize;
            bytes.get(28..28 + len * 2)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
        }
        _ => return None,
    };
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16(&units[..end]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record_v2(path: &str) -> Vec<u8> {
        let units: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let mut bytes = Vec::new();
        bytes.extend(2u64.to_le_bytes());
        bytes.extend(10u64.to_le_bytes());
        bytes.extend(0u64.to_le_bytes());
        bytes.extend((units.len() as u32).to_le_bytes());
        bytes.extend(units.iter().flat_map(|u| u.to_le_bytes()));
        bytes
    }

    #[test]
    fn reads_bin_records() {
        assert_eq!(original_path(&record_v2(r"C:\Users\me\olá.txt")).as_deref(), Some(r"C:\Users\me\olá.txt"));
        assert_eq!(original_path(&[1, 2, 3]), None);
        assert_eq!(
            item_for(Path::new(r"C:\$Recycle.Bin\S-1\$IAB12.txt")),
            Path::new(r"C:\$Recycle.Bin\S-1\$RAB12.txt")
        );
        assert_eq!(drive_root(Path::new(r"D:\Games\x")), Some(PathBuf::from(r"D:\")));
    }

    #[test]
    fn deletes_to_the_bin_and_restores() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("aureola-recycle-test.txt");
        fs::write(&file, "keep me").unwrap();
        let file = fs::canonicalize(&file).unwrap();
        let file = PathBuf::from(file.to_string_lossy().trim_start_matches(r"\\?\"));
        let in_bin = recycle(&file).unwrap();
        assert!(!file.exists());
        let bin = in_bin.bin.expect("found in the bin");
        restore(&bin, in_bin.info.as_deref(), &file).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "keep me");
    }
}
