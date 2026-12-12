//! Deletes what the person confirmed, one job at a time, on its own thread.
//! It never follows a junction or symbolic link: it removes the link itself, not what it points to.

use std::fs;
use std::io::Write;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::json;

use crate::win;

const DIR: u32 = 0x10;
const READ_ONLY: u32 = 0x1;
const REPARSE: u32 = 0x400;
const DIR_NOT_EMPTY: i32 = 145;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Empty the folder, keep it.
    Clean,
    /// Empty the folder, but keep anything changed in the last day.
    CleanOld,
    /// Delete for good.
    Delete,
    /// Move to the Recycle Bin.
    Recycle,
    /// Empty this drive's Recycle Bin.
    Bin,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Clean => "clean",
            Mode::CleanOld => "cleanold",
            Mode::Delete => "delete",
            Mode::Recycle => "recycle",
            Mode::Bin => "bin",
        }
    }
}

#[derive(Default)]
pub struct Job {
    pub running: AtomicBool,
    pub cancel: AtomicBool,
    pub files: AtomicU64,
    pub bytes: AtomicU64,
    pub failed: AtomicU64,
    pub skipped: AtomicU64,
    pub current: Mutex<String>,
    pub summary: Mutex<Option<String>>,
    errors: Mutex<Vec<String>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Job {
    fn reset(&self) {
        for c in [&self.files, &self.bytes, &self.failed, &self.skipped] {
            c.store(0, Relaxed);
        }
        self.cancel.store(false, Relaxed);
        lock(&self.errors).clear();
        *lock(&self.summary) = None;
        lock(&self.current).clear();
    }

    fn note(&self, path: &str, message: &str) {
        let mut e = lock(&self.errors);
        if e.len() < 25 {
            e.push(format!("{path}: {message}"));
        }
    }

    /// Starts a job, or says why it can't.
    pub fn begin(
        self: &Arc<Self>,
        items: Vec<(Mode, String)>,
        drive: String,
        log: String,
    ) -> Result<(), String> {
        if self.running.swap(true, Relaxed) {
            return Err("Another delete is still running.".into());
        }
        self.reset();
        let job = Arc::clone(self);
        std::thread::Builder::new()
            .name("delete".into())
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                win::init_com();
                let s = job.run(&items, &drive, Some(&log));
                lock(&job.current).clear();
                *lock(&job.summary) = Some(s);
                job.running.store(false, Relaxed);
            })
            .map_err(|e| {
                self.running.store(false, Relaxed);
                format!("Couldn't start: {e}")
            })?;
        Ok(())
    }

    /// Runs the items one by one and returns the summary JSON the page shows.
    pub fn run(&self, items: &[(Mode, String)], drive: &str, log: Option<&str>) -> String {
        let free_before = win::free_bytes(drive);
        let (mut recycled, mut done) = (0u64, 0usize);
        let mut lines = String::new();
        for (mode, path) in items {
            if self.cancel.load(Relaxed) {
                break;
            }
            *lock(&self.current) = path.clone();
            let (b0, f0) = (self.bytes.load(Relaxed), self.failed.load(Relaxed));
            let result = match mode {
                Mode::Bin => self.empty_bin(drive),
                Mode::Recycle => self.recycle(path).map(|()| recycled += 1),
                Mode::Delete => self.delete_tree(path, false, 0),
                Mode::Clean => self.delete_tree(path, true, 0),
                Mode::CleanOld => self.delete_tree(path, true, 24),
            };
            match &result {
                Err(problem) => {
                    self.failed.fetch_add(1, Relaxed);
                    self.note(path, problem);
                }
                Ok(()) => {
                    let left = self.failed.load(Relaxed) - f0;
                    if left > 0 {
                        self.note(
                            path,
                            &format!(
                                "{left} item(s) were in use or protected and were left in place."
                            ),
                        );
                    }
                }
            }
            done += 1;
            lines.push_str(&format!(
                "{}\t{}\t{}\t{} bytes\t{}\r\n",
                win::log_stamp(),
                mode.name(),
                path,
                self.bytes.load(Relaxed) - b0,
                result.as_ref().err().map_or("ok", String::as_str)
            ));
        }
        if let Some(log) = log {
            // The log is a record, not a requirement: a delete that worked isn't undone if it can't be written.
            if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(log) {
                let _ = f.write_all(lines.as_bytes());
            }
        }
        json!({
            "ok": true, "done": done, "total": items.len(),
            "files": self.files.load(Relaxed), "bytes": self.bytes.load(Relaxed),
            "failed": self.failed.load(Relaxed), "skipped": self.skipped.load(Relaxed),
            "recycled": recycled, "freeBefore": free_before, "freeAfter": win::free_bytes(drive),
            "cancelled": self.cancel.load(Relaxed), "errors": *lock(&self.errors),
        })
        .to_string()
    }

    /// Deletes a file or folder for good. keep_root: empty the folder but keep it.
    /// min_age_hours: leave files and folders changed more recently than this.
    pub fn delete_tree(
        &self,
        path: &str,
        keep_root: bool,
        min_age_hours: u64,
    ) -> Result<(), String> {
        let md = fs::symlink_metadata(path).map_err(|_| "It no longer exists.".to_string())?;
        let attrs = md.file_attributes();
        let cutoff = if min_age_hours > 0 {
            win::now_filetime().saturating_sub(min_age_hours * 36_000_000_000)
        } else {
            u64::MAX
        };
        if attrs & DIR == 0 {
            if !keep_root {
                self.delete_one(Path::new(path), &md);
            }
            return Ok(());
        }
        if attrs & REPARSE != 0 {
            // A junction or directory link: remove the link only, never what it points to.
            if !keep_root {
                fs::remove_dir(path).map_err(|e| format!("Couldn't remove the link: {e}"))?;
                self.files.fetch_add(1, Relaxed);
            }
            return Ok(());
        }
        self.walk(Path::new(path), cutoff);
        if !keep_root && !self.cancel.load(Relaxed) {
            self.remove_dir(Path::new(path), &md);
        }
        Ok(())
    }

    fn walk(&self, dir: &Path, cutoff: u64) {
        let Ok(rd) = fs::read_dir(dir) else {
            self.failed.fetch_add(1, Relaxed);
            return;
        };
        let mut subdirs = Vec::new();
        for entry in rd.flatten() {
            if self.cancel.load(Relaxed) {
                return;
            }
            // On Windows this comes from the directory listing itself and does not follow links.
            let Ok(md) = entry.metadata() else {
                self.failed.fetch_add(1, Relaxed);
                continue;
            };
            let attrs = md.file_attributes();
            let full = entry.path();
            if attrs & DIR != 0 {
                if attrs & REPARSE != 0 {
                    clear_read_only(&full, &md);
                    match fs::remove_dir(&full) {
                        Ok(()) => self.files.fetch_add(1, Relaxed),
                        Err(_) => self.failed.fetch_add(1, Relaxed),
                    };
                } else {
                    subdirs.push((full, md));
                }
            } else if md.last_write_time() > cutoff {
                self.skipped.fetch_add(1, Relaxed);
            } else {
                self.delete_one(&full, &md);
            }
        }
        for (sub, md) in subdirs {
            if self.cancel.load(Relaxed) {
                return;
            }
            self.walk(&sub, cutoff);
            if md.last_write_time() <= cutoff {
                self.remove_dir(&sub, &md);
            }
        }
    }

    fn remove_dir(&self, dir: &Path, md: &fs::Metadata) {
        clear_read_only(dir, md);
        if let Err(e) = fs::remove_dir(dir) {
            // Not empty: something inside was in use or kept, and was already counted.
            if e.raw_os_error() != Some(DIR_NOT_EMPTY) {
                self.failed.fetch_add(1, Relaxed);
            }
        }
    }

    fn delete_one(&self, file: &Path, md: &fs::Metadata) {
        clear_read_only(file, md);
        if fs::remove_file(file).is_ok() {
            self.files.fetch_add(1, Relaxed);
            if md.file_attributes() & REPARSE == 0 {
                self.bytes.fetch_add(md.file_size(), Relaxed);
            }
        } else {
            self.failed.fetch_add(1, Relaxed);
        }
    }

    fn recycle(&self, path: &str) -> Result<(), String> {
        if fs::symlink_metadata(path).is_err() {
            return Err("It no longer exists.".into());
        }
        win::recycle(path)?;
        if fs::symlink_metadata(path).is_ok() {
            return Err("Part of it is still there, probably because a file is in use.".into());
        }
        self.files.fetch_add(1, Relaxed);
        Ok(())
    }

    fn empty_bin(&self, drive: &str) -> Result<(), String> {
        let before = win::bin_size(drive).unwrap_or(0);
        win::empty_bin(drive)?;
        let after = win::bin_size(drive).unwrap_or(0);
        self.bytes.fetch_add(before.saturating_sub(after), Relaxed);
        Ok(())
    }
}

fn clear_read_only(path: &Path, md: &fs::Metadata) {
    if md.file_attributes() & READ_ONLY != 0 {
        let mut perm = md.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        // Windows only: clears the read-only attribute.
        perm.set_readonly(false);
        let _ = fs::set_permissions(path, perm);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn scratch(name: &str) -> std::path::PathBuf {
        let p = std::env::current_dir().unwrap().join("target").join(name);
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn delete_removes_everything_but_never_follows_a_junction() {
        let base = scratch("delete-test");
        let tree = base.join("tree");
        let outside = base.join("outside");
        fs::create_dir_all(tree.join("a")).unwrap();
        fs::create_dir_all(tree.join(r"deep\x\y\z")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(tree.join(r"a\one.txt"), "x".repeat(100)).unwrap();
        fs::write(tree.join(r"deep\x\y\z\deep.txt"), "d").unwrap();
        let ro = tree.join(r"a\readonly.txt");
        fs::write(&ro, "r").unwrap();
        let mut perm = fs::metadata(&ro).unwrap().permissions();
        perm.set_readonly(true);
        fs::set_permissions(&ro, perm).unwrap();
        fs::write(outside.join("keep.txt"), "must survive").unwrap();
        let ok = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(tree.join("link"))
            .arg(&outside)
            .output()
            .unwrap();
        assert!(ok.status.success());
        assert!(tree.join(r"link\keep.txt").exists());

        let job = Job::default();
        job.delete_tree(&tree.to_string_lossy(), false, 0).unwrap();
        assert!(!tree.exists(), "the folder is gone");
        assert!(
            outside.join("keep.txt").exists(),
            "the junction's target survives"
        );
        assert_eq!(job.failed.load(Relaxed), 0);
        assert!(job.bytes.load(Relaxed) >= 102);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn clean_old_keeps_the_folder_and_recent_files() {
        let base = scratch("clean-test");
        fs::create_dir_all(base.join("old")).unwrap();
        fs::write(base.join(r"old\stale.bin"), "old").unwrap();
        let stale = fs::File::options()
            .write(true)
            .open(base.join(r"old\stale.bin"))
            .unwrap();
        let three_days = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 86_400);
        stale.set_modified(three_days).unwrap();
        drop(stale);
        fs::write(base.join("fresh.bin"), "new").unwrap();
        let job = Job::default();
        job.delete_tree(&base.to_string_lossy(), true, 24).unwrap();
        assert!(base.exists());
        assert!(!base.join(r"old\stale.bin").exists());
        assert!(base.join("fresh.bin").exists());
        assert_eq!(job.skipped.load(Relaxed), 1);
        fs::remove_dir_all(&base).unwrap();
    }
}
