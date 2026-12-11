//! Files shown to Aureola with the next message: dropped on the window, pasted (Ctrl+V: files copied
//! in Explorer, or a picture such as a Win+Shift+S clipping), picked with the paperclip, or a
//! picture of the screen from the "olha minha tela" hotkey. Pictures that are not files yet are
//! saved first, in `attachments` in Aureola's data folder.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

/// Most files on one message.
pub const MAX_FILES: usize = 10;
/// Pictures Aureola makes (pasted, the screen) are at most this wide.
pub const PICTURE_WIDTH: u32 = 1920;
/// Saved pictures older than this are removed when Aureola starts.
const KEEP_DAYS: u64 = 30;

pub struct Tray {
    files: Vec<String>,
    dir: PathBuf,
    /// Files added from other threads (the hotkey).
    inbox: Arc<Mutex<Vec<String>>>,
    /// The open-file dialog's answer, while it is open.
    picker: Option<Receiver<Vec<String>>>,
}

impl Tray {
    pub fn new(data_dir: &Path) -> Self {
        let dir = data_dir.join("attachments");
        forget_old(&dir);
        Self { files: Vec::new(), dir, inbox: Arc::default(), picker: None }
    }

    pub fn files(&self) -> &[String] {
        &self.files
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The files, for a message (the tray is empty after).
    pub fn take(&mut self) -> Vec<String> {
        std::mem::take(&mut self.files)
    }

    pub fn add(&mut self, path: String) {
        if !self.files.contains(&path) && self.files.len() < MAX_FILES {
            self.files.push(path);
        }
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.files.len() {
            self.files.remove(index);
        }
    }

    /// Where another thread puts files (they come in at the next frame).
    pub fn inbox(&self) -> Arc<Mutex<Vec<String>>> {
        self.inbox.clone()
    }

    /// The folder pictures are saved in.
    pub fn dir(&self) -> PathBuf {
        self.dir.clone()
    }

    /// Takes in what other threads and the dialog brought; true when something came.
    pub fn collect(&mut self) -> bool {
        let mut came: Vec<String> = std::mem::take(&mut *self.inbox.lock().expect("attachments lock"));
        if let Some(picker) = &self.picker
            && let Ok(files) = picker.try_recv()
        {
            came.extend(files);
            self.picker = None;
        }
        let any = !came.is_empty();
        for file in came {
            self.add(file);
        }
        any
    }

    /// Ctrl+V: files copied in Explorer, or a picture. False when the clipboard has neither (it is
    /// then text, which the message box pastes itself).
    pub fn paste(&mut self) -> bool {
        let files = aureola_tools::system::clipboard_files();
        if !files.is_empty() {
            for file in files.into_iter().filter(|f| Path::new(f).is_file()) {
                self.add(file);
            }
            return true;
        }
        match aureola_tools::system::clipboard_picture(PICTURE_WIDTH)
            .and_then(|png| save_png(&self.dir, "colado", &png))
        {
            Some(file) => {
                self.add(file);
                true
            }
            None => false,
        }
    }

    /// The paperclip: Windows' open-file dialog, on a thread of its own.
    pub fn pick(&mut self, ctx: &eframe::egui::Context, owner: Option<isize>) {
        if self.picker.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("aureola-pick".into()).spawn(move || {
            let files = open_dialog(owner).unwrap_or_default();
            let _ = tx.send(files);
            ctx.request_repaint();
        });
        if spawned.is_ok() {
            self.picker = Some(rx);
        }
    }
}

/// Saves a picture as `<name>-<time>.png` in `dir`; its full path.
pub fn save_png(dir: &Path, name: &str, png: &[u8]) -> Option<String> {
    std::fs::create_dir_all(dir).ok()?;
    let now = stamp();
    let mut path = dir.join(format!("{name}-{now}.png"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{name}-{now}-{n}.png"));
        n += 1;
    }
    std::fs::write(&path, png).ok()?;
    Some(path.display().to_string())
}

/// Local time as `YYYYMMDD-HHMMSS`.
fn stamp() -> String {
    use aureola_core::time;
    let secs = time::unix_secs(std::time::SystemTime::now()) + time::local_offset_secs();
    let (year, month, day) = time::civil_from_days(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    format!("{year:04}{month:02}{day:02}-{:02}{:02}{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// A picture of the screen (the monitor under the mouse, Aureola left out), saved.
pub fn screen_picture(dir: &Path) -> Option<String> {
    match aureola_tools::desktop::shot::monitor_shot(PICTURE_WIDTH) {
        Ok(shot) => save_png(dir, "tela", &shot.png),
        Err(e) => {
            tracing::warn!("screen picture: {}", e.0);
            None
        }
    }
}

/// Removes saved pictures older than [`KEEP_DAYS`].
fn forget_old(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let limit = std::time::Duration::from_secs(KEEP_DAYS * 24 * 3600);
    for entry in entries.flatten() {
        let old = entry.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok());
        if old.is_some_and(|age| age > limit) && entry.path().extension().is_some_and(|e| e == "png") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The file name to show on a chip.
pub fn name_of(path: &str) -> String {
    Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

#[cfg(windows)]
fn open_dialog(owner: Option<isize>) -> windows::core::Result<Vec<String>> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    };
    use windows::Win32::UI::Shell::{
        FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    };
    use windows::core::HSTRING;

    // SAFETY: COM on this thread (apartment-threaded, as the dialog wants); every string the shell
    // gives is freed after it is copied.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST)?;
        dialog.SetTitle(&HSTRING::from("Mostrar à Auréola"))?;
        // Cancelled: an error, and no files.
        if dialog.Show(owner.map(|h| HWND(h as *mut _))).is_err() {
            return Ok(Vec::new());
        }
        let items = dialog.GetResults()?;
        let mut files = Vec::new();
        for i in 0..items.GetCount()? {
            let name = items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            files.push(name.to_string().unwrap_or_default());
            CoTaskMemFree(Some(name.0 as *const _));
        }
        Ok(files.into_iter().filter(|f| !f.is_empty()).collect())
    }
}

#[cfg(not(windows))]
fn open_dialog(_owner: Option<isize>) -> Result<Vec<String>, ()> {
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tray_keeps_each_file_once_and_empties_on_send() {
        let dir = tempfile::tempdir().unwrap();
        let mut tray = Tray::new(dir.path());
        tray.add("C:\\a.png".into());
        tray.add("C:\\a.png".into());
        tray.inbox().lock().unwrap().push("C:\\b.pdf".into());
        assert!(tray.collect());
        assert_eq!(tray.files(), ["C:\\a.png", "C:\\b.pdf"]);
        tray.remove(0);
        assert_eq!(tray.take(), ["C:\\b.pdf"]);
        assert!(tray.is_empty());
        let saved = save_png(&tray.dir(), "tela", b"\x89PNG").unwrap();
        assert!(name_of(&saved).starts_with("tela-") && Path::new(&saved).is_file());
    }
}
