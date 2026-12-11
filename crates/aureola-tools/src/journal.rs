//! The undo journal: every change Aureola makes to files is written down (`journal.jsonl` in the data
//! folder), with a copy of what an overwrite replaced (`undo\`), so the `undo` tool can put things
//! back, newest first.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// Changes kept; older ones (and their backups) are dropped.
const MAX_ENTRIES: usize = 300;

/// Tools run in parallel: one journal write at a time.
static LOCK: Mutex<()> = Mutex::new(());

/// One change, with what is needed to take it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum Change {
    /// A file was written. `backup` holds what it replaced; `None` means the file was new.
    Wrote {
        path: PathBuf,
        backup: Option<PathBuf>,
    },
    /// A folder was created (the topmost one that did not exist).
    MadeDir {
        path: PathBuf,
    },
    /// Something was copied to `to`.
    Copied {
        to: PathBuf,
    },
    Moved {
        from: PathBuf,
        to: PathBuf,
    },
    /// Sent to the Recycle Bin. `bin` is where it sits in the bin and `info` the bin's record of
    /// it, when they could be found.
    Recycled {
        path: PathBuf,
        bin: Option<PathBuf>,
        info: Option<PathBuf>,
    },
}

impl Change {
    /// One line for the model and the timeline.
    pub fn describe(&self) -> String {
        match self {
            Self::Wrote { path, backup: Some(_) } => format!("changed {}", path.display()),
            Self::Wrote { path, backup: None } => format!("created {}", path.display()),
            Self::MadeDir { path } => format!("created folder {}", path.display()),
            Self::Copied { to } => format!("copied to {}", to.display()),
            Self::Moved { from, to } => format!("moved {} to {}", from.display(), to.display()),
            Self::Recycled { path, .. } => format!("sent {} to the Recycle Bin", path.display()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// UTC, `YYYY-MM-DDTHH:MMZ`.
    pub at: String,
    #[serde(flatten)]
    pub change: Change,
}

#[derive(Debug, Clone)]
pub struct Journal {
    file: PathBuf,
    backups: PathBuf,
}

impl Journal {
    pub fn new(data_dir: &Path) -> Self {
        Self { file: data_dir.join("journal.jsonl"), backups: data_dir.join("undo") }
    }

    /// Copies `path` (a file) aside, so an overwrite can be undone. Returns where the copy is.
    pub fn backup(&self, path: &Path) -> io::Result<PathBuf> {
        fs::create_dir_all(&self.backups)?;
        let name = path.file_name().map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let copy = self.backups.join(format!("{stamp}-{name}"));
        fs::copy(path, &copy)?;
        Ok(copy)
    }

    pub fn record(&self, change: Change) -> io::Result<()> {
        self.push(Entry { at: crate::util::now_utc(), change })
    }

    /// Adds an entry at the end (newest).
    pub fn push(&self, entry: Entry) -> io::Result<()> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(dir) = self.file.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut line = serde_json::to_string(&entry).map_err(io::Error::other)?;
        line.push('\n');
        OpenOptions::new().create(true).append(true).open(&self.file)?.write_all(line.as_bytes())?;
        let entries = self.read();
        if entries.len() > MAX_ENTRIES {
            let (dropped, kept) = entries.split_at(entries.len() - MAX_ENTRIES);
            for entry in dropped {
                self.forget_backup(&entry.change);
            }
            self.write_all(kept)?;
        }
        Ok(())
    }

    /// The newest `count` entries, newest first.
    pub fn recent(&self, count: usize) -> Vec<Entry> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.read().into_iter().rev().take(count).collect()
    }

    /// Removes and returns the newest entry.
    pub fn take_last(&self) -> io::Result<Option<Entry>> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut entries = self.read();
        let last = entries.pop();
        if last.is_some() {
            self.write_all(&entries)?;
        }
        Ok(last)
    }

    /// Deletes the backup an entry kept, once it is no longer needed.
    pub fn forget_backup(&self, change: &Change) {
        if let Change::Wrote { backup: Some(backup), .. } = change
            && backup.starts_with(&self.backups)
        {
            let _ = fs::remove_file(backup);
        }
    }

    fn read(&self) -> Vec<Entry> {
        let Ok(text) = fs::read_to_string(&self.file) else { return Vec::new() };
        text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
    }

    fn write_all(&self, entries: &[Entry]) -> io::Result<()> {
        let mut text = String::new();
        for entry in entries {
            text.push_str(&serde_json::to_string(entry).map_err(io::Error::other)?);
            text.push('\n');
        }
        aureola_core::fs::atomic_write(&self.file, text.as_bytes()).map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_takes_back_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path());
        assert_eq!(journal.take_last().unwrap(), None);
        journal.record(Change::MadeDir { path: "a".into() }).unwrap();
        journal.record(Change::Copied { to: "b".into() }).unwrap();
        let recent = journal.recent(5);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].change, Change::Copied { to: "b".into() });
        assert_eq!(journal.take_last().unwrap().unwrap().change, Change::Copied { to: "b".into() });
        assert_eq!(journal.recent(5).len(), 1);
    }

    #[test]
    fn backups_are_copies_and_go_away_with_their_entry() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path());
        let file = dir.path().join("note.txt");
        fs::write(&file, "old").unwrap();
        let backup = journal.backup(&file).unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), "old");
        journal.forget_backup(&Change::Wrote { path: file, backup: Some(backup.clone()) });
        assert!(!backup.exists());
    }

    #[test]
    fn keeps_a_bounded_history() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path());
        for i in 0..MAX_ENTRIES + 5 {
            journal.record(Change::Copied { to: format!("{i}").into() }).unwrap();
        }
        let recent = journal.recent(usize::MAX);
        assert_eq!(recent.len(), MAX_ENTRIES);
        assert_eq!(recent[0].change, Change::Copied { to: format!("{}", MAX_ENTRIES + 4).into() });
    }
}
