//! Putting a trimmed copy in its original's place without risking either.
//!
//! The copy is finished and checked before this starts (see [`crate::clip`]).
//! Then, in this order:
//!
//! 1. the original goes to the Recycle Bin (Trash),
//! 2. the copy takes the name, which is free now. It never moves over a file.
//!
//! Whatever fails, both files still exist: the original where it was or in the
//! bin, and the copy under its name or one beside it. Only when there is no
//! bin, and the user said so, is the original deleted.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What the system calls the place deleted files go.
pub const BIN: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

/// How long to wait for whoever still has the original open: the engine lets
/// go of it on its own thread, and a virus scanner may be reading it.
const TRIES: usize = 40;
const BETWEEN: Duration = Duration::from_millis(75);

#[derive(Clone, Debug, PartialEq)]
pub struct Swap {
    /// The finished copy, under its scratch name beside the original.
    pub trimmed: PathBuf,
    pub original: PathBuf,
    /// Where the copy goes: the original's own name, or the same with another
    /// extension when the original's container can't be written.
    pub target: PathBuf,
    /// A name beside the original for when `target` can't be had.
    pub beside: PathBuf,
}

#[derive(Debug, PartialEq)]
pub enum End {
    /// The copy is at `target`, the original in the bin (or deleted, if asked for).
    Done,
    /// The original can't go to the bin. Nothing has changed: ask what to do.
    NoBin(String),
    /// The original is untouched; the copy is at this path.
    Beside(PathBuf, String),
    /// The original is in the bin, but the copy is at this path instead of `target`.
    Astray(PathBuf, String),
}

/// What a swap does to files, so that tests can make any step fail.
pub trait Disk {
    /// Whether another program holds the file so that it can't be moved.
    fn busy(&self, path: &Path) -> bool;
    /// Moves a file to the bin. On an error it is still where it was.
    fn bin(&self, path: &Path) -> Result<(), String>;
    /// Moves a file to a name nothing has. An error if something does.
    fn place(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// Moves a file over another, in one step.
    fn place_over(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn delete(&self, path: &Path) -> io::Result<()>;
    fn wait(&self);
}

pub fn swap(disk: &impl Disk, swap: &Swap) -> End {
    if swap.target != swap.original && swap.target.exists() {
        return keep_both(disk, swap, format!("{} already exists", name(&swap.target)));
    }
    if !free(disk, &swap.original) {
        return keep_both(disk, swap, "another program is using the original".into());
    }
    if let Err(why) = disk.bin(&swap.original) {
        return End::NoBin(why);
    }
    if swap.original.exists() {
        return End::NoBin("it stayed where it was".into());
    }
    match disk.place(&swap.trimmed, &swap.target) {
        Ok(()) => End::Done,
        Err(err) => End::Astray(settle(disk, swap), err.to_string()),
    }
}

/// The user agreed to delete the original, for want of a bin.
pub fn swap_for_good(disk: &impl Disk, swap: &Swap) -> End {
    if !free(disk, &swap.original) {
        return keep_both(disk, swap, "another program is using the original".into());
    }
    if swap.target == swap.original {
        // In one step: there is no moment without the file.
        return match disk.place_over(&swap.trimmed, &swap.target) {
            Ok(()) => End::Done,
            Err(err) => keep_both(disk, swap, err.to_string()),
        };
    }
    if let Err(err) = disk.place(&swap.trimmed, &swap.target) {
        return keep_both(disk, swap, err.to_string());
    }
    match disk.delete(&swap.original) {
        Ok(()) => End::Done,
        Err(err) => End::Beside(swap.target.clone(), err.to_string()),
    }
}

/// Leaves the original alone and gives the copy a name of its own.
pub fn keep_both(disk: &impl Disk, swap: &Swap, why: String) -> End {
    End::Beside(settle(disk, swap), why)
}

/// Gives the copy the name beside the original, or leaves it under its scratch name.
fn settle(disk: &impl Disk, swap: &Swap) -> PathBuf {
    match disk.place(&swap.trimmed, &swap.beside) {
        Ok(()) => swap.beside.clone(),
        Err(_) => swap.trimmed.clone(),
    }
}

fn free(disk: &impl Disk, path: &Path) -> bool {
    for _ in 0..TRIES {
        if !disk.busy(path) {
            return true;
        }
        disk.wait();
    }
    false
}

/// Whether `path` is an existing file the save dialog didn't ask about: that
/// only knows the name it was `given`, before Reel completed it.
pub fn unasked(given: &Path, path: &Path) -> bool {
    given != path && path.exists()
}

/// A path's file name, to show.
pub fn name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// The real disk.
pub struct Files;

impl Disk for Files {
    fn busy(&self, path: &Path) -> bool {
        held(path)
    }

    fn bin(&self, path: &Path) -> Result<(), String> {
        #[allow(unused_mut)]
        let mut bin = trash::TrashContext::default();
        // Not through Finder, which would first ask whether Reel may control it.
        #[cfg(target_os = "macos")]
        {
            use trash::macos::{DeleteMethod, TrashContextExtMacos};
            bin.set_delete_method(DeleteMethod::NsFileManager);
        }
        #[cfg(not(windows))]
        let done = bin.delete(path);
        // Windows' Recycle Bin wants a thread that is a single-threaded apartment.
        // GPUI's background threads, where this runs, belong to the other kind for
        // good, and there it refuses every file.
        #[cfg(windows)]
        let done = std::thread::scope(|threads| threads.spawn(|| bin.delete(path)).join())
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        done.map_err(|err| err.to_string())
    }

    fn place(&self, from: &Path, to: &Path) -> io::Result<()> {
        // A second name for the same file fails if the name is taken, which a
        // rename doesn't on every system.
        match std::fs::hard_link(from, to) {
            Ok(()) => {
                let _ = std::fs::remove_file(from);
                Ok(())
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(err),
            // No such links here (FAT, some network drives).
            Err(_) if to.symlink_metadata().is_ok() => Err(io::ErrorKind::AlreadyExists.into()),
            Err(_) => std::fs::rename(from, to),
        }
    }

    fn place_over(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }

    fn delete(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    fn wait(&self) {
        std::thread::sleep(BETWEEN);
    }
}

/// Windows refuses to move a file somebody opened without saying that is fine.
#[cfg(windows)]
fn held(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE: u32 = 0x0001_0000;
    const SHARE_ALL: u32 = 7;
    const SHARING_VIOLATION: i32 = 32;
    std::fs::OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(SHARE_ALL)
        .open(path)
        .is_err_and(|err| err.raw_os_error() == Some(SHARING_VIOLATION))
}

#[cfg(not(windows))]
fn held(_: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    /// A folder of its own for a test, removed when it is done.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("reel-replace-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        /// An original and its finished trim.
        fn swap(&self, original: &str, target: &str) -> Swap {
            let swap = Swap {
                trimmed: self.0.join(".trim.mp4"),
                original: self.0.join(original),
                target: self.0.join(target),
                beside: self.0.join("beside.mp4"),
            };
            std::fs::write(&swap.trimmed, "trimmed").unwrap();
            std::fs::write(&swap.original, "original").unwrap();
            swap
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The real disk with a bin that is a list, and steps that fail on request.
    #[derive(Default)]
    struct Faulty {
        no_bin: bool,
        /// How many more times the original is found in use.
        busy: Cell<usize>,
        /// Nothing can be moved to these.
        blocked: Vec<PathBuf>,
        no_delete: bool,
        binned: RefCell<Vec<String>>,
        waits: Cell<usize>,
    }

    impl Faulty {
        fn check(&self, to: &Path) -> io::Result<()> {
            if self.blocked.iter().any(|p| p == to) { Err(io::Error::other("blocked")) } else { Ok(()) }
        }
    }

    impl Disk for Faulty {
        fn busy(&self, _: &Path) -> bool {
            self.busy.replace(self.busy.get().saturating_sub(1)) > 0
        }
        fn bin(&self, path: &Path) -> Result<(), String> {
            if self.no_bin {
                return Err("no bin".into());
            }
            self.binned.borrow_mut().push(std::fs::read_to_string(path).unwrap());
            std::fs::remove_file(path).unwrap();
            Ok(())
        }
        fn place(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.check(to).and_then(|()| Files.place(from, to))
        }
        fn place_over(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.check(to).and_then(|()| Files.place_over(from, to))
        }
        fn delete(&self, path: &Path) -> io::Result<()> {
            if self.no_delete { Err(io::Error::other("denied")) } else { Files.delete(path) }
        }
        fn wait(&self) {
            self.waits.set(self.waits.get() + 1);
        }
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_else(|_| "nothing".into())
    }

    #[test]
    fn a_trim_takes_the_name_and_the_original_goes_to_the_bin() {
        let folder = Folder::new("done");
        let (disk, s) = (Faulty::default(), folder.swap("a.mp4", "a.mp4"));
        assert_eq!(swap(&disk, &s), End::Done);
        assert_eq!(read(&s.target), "trimmed");
        assert_eq!(*disk.binned.borrow(), ["original"]);
        assert!(!s.trimmed.exists(), "no scratch file left");
    }

    #[test]
    fn another_container_leaves_no_original_behind() {
        let folder = Folder::new("container");
        let (disk, s) = (Faulty::default(), folder.swap("a.avi", "a.mp4"));
        assert_eq!(swap(&disk, &s), End::Done);
        assert_eq!((read(&s.target), read(&s.original)), ("trimmed".into(), "nothing".into()));
        assert_eq!(*disk.binned.borrow(), ["original"]);
    }

    #[test]
    fn waits_for_the_original_to_be_let_go() {
        let folder = Folder::new("wait");
        let (disk, s) = (Faulty { busy: Cell::new(5), ..Default::default() }, folder.swap("a.mp4", "a.mp4"));
        assert_eq!(swap(&disk, &s), End::Done);
        assert_eq!(disk.waits.get(), 5);
    }

    #[test]
    fn a_file_held_for_good_stays_and_the_trim_is_kept_beside_it() {
        let folder = Folder::new("held");
        let (disk, s) = (Faulty { busy: Cell::new(usize::MAX), ..Default::default() }, folder.swap("a.mp4", "a.mp4"));
        assert!(matches!(swap(&disk, &s), End::Beside(at, _) if at == s.beside));
        assert_eq!((read(&s.original), read(&s.beside)), ("original".into(), "trimmed".into()));
        assert!(disk.binned.borrow().is_empty());
    }

    #[test]
    fn without_a_bin_nothing_changes_until_the_user_says() {
        let folder = Folder::new("nobin");
        let (disk, s) = (Faulty { no_bin: true, ..Default::default() }, folder.swap("a.mp4", "a.mp4"));
        assert_eq!(swap(&disk, &s), End::NoBin("no bin".into()));
        assert_eq!((read(&s.original), read(&s.trimmed)), ("original".into(), "trimmed".into()));
        // "Delete the original"
        assert_eq!(swap_for_good(&disk, &s), End::Done);
        assert_eq!((read(&s.target), read(&s.trimmed)), ("trimmed".into(), "nothing".into()));
    }

    #[test]
    fn without_a_bin_both_can_be_kept() {
        let folder = Folder::new("both");
        let (disk, s) = (Faulty { no_bin: true, ..Default::default() }, folder.swap("a.mp4", "a.mp4"));
        assert!(matches!(keep_both(&disk, &s, String::new()), End::Beside(at, _) if at == s.beside));
        assert_eq!((read(&s.original), read(&s.beside)), ("original".into(), "trimmed".into()));
    }

    #[test]
    fn a_name_that_cant_be_had_after_the_bin_loses_nothing() {
        let folder = Folder::new("astray");
        let s = folder.swap("a.mp4", "a.mp4");
        let disk = Faulty { blocked: vec![s.target.clone()], ..Default::default() };
        assert_eq!(swap(&disk, &s), End::Astray(s.beside.clone(), "blocked".into()));
        assert_eq!(read(&s.beside), "trimmed");
        assert_eq!(*disk.binned.borrow(), ["original"]);

        // Not even the name beside it: the scratch file stays, and is named.
        let s = folder.swap("b.mp4", "b.mp4");
        let disk = Faulty { blocked: vec![s.target.clone(), s.beside.clone()], ..Default::default() };
        assert_eq!(swap(&disk, &s), End::Astray(s.trimmed.clone(), "blocked".into()));
        assert_eq!(read(&s.trimmed), "trimmed");
    }

    #[test]
    fn a_target_that_turned_up_meanwhile_is_left_alone() {
        let folder = Folder::new("taken");
        let (disk, s) = (Faulty::default(), folder.swap("a.avi", "a.mp4"));
        std::fs::write(&s.target, "someone else's").unwrap();
        assert!(matches!(swap(&disk, &s), End::Beside(at, _) if at == s.beside));
        assert_eq!((read(&s.target), read(&s.original)), ("someone else's".into(), "original".into()));
    }

    #[test]
    fn deleting_for_good_can_fail_at_each_step() {
        let folder = Folder::new("forgood");
        // The one-step move fails: both are kept.
        let s = folder.swap("a.mp4", "a.mp4");
        let disk = Faulty { blocked: vec![s.target.clone()], ..Default::default() };
        assert!(matches!(swap_for_good(&disk, &s), End::Beside(at, _) if at == s.beside));
        assert_eq!((read(&s.original), read(&s.beside)), ("original".into(), "trimmed".into()));
        std::fs::remove_file(&s.beside).unwrap();
        // The copy is in place but the original can't be deleted: both are there.
        let s = folder.swap("b.avi", "b.mp4");
        let disk = Faulty { no_delete: true, ..Default::default() };
        assert!(matches!(swap_for_good(&disk, &s), End::Beside(at, _) if at == s.target));
        assert_eq!((read(&s.original), read(&s.target)), ("original".into(), "trimmed".into()));
        // The target can't be written: both are kept.
        let s = folder.swap("c.avi", "c.mp4");
        let disk = Faulty { blocked: vec![s.target.clone()], ..Default::default() };
        assert!(matches!(swap_for_good(&disk, &s), End::Beside(at, _) if at == s.beside));
        assert_eq!((read(&s.original), read(&s.beside)), ("original".into(), "trimmed".into()));
    }

    #[test]
    fn asks_only_about_what_the_save_dialog_did_not() {
        let folder = Folder::new("unasked");
        let (typed, completed) = (folder.0.join("clip"), folder.0.join("clip.mp4"));
        assert!(!unasked(&typed, &completed), "nothing there");
        std::fs::write(&completed, "old").unwrap();
        assert!(unasked(&typed, &completed));
        assert!(!unasked(&completed, &completed), "the dialog asked about this one");
    }

    #[test]
    fn placing_never_overwrites() {
        let folder = Folder::new("place");
        let (from, to) = (folder.0.join("from"), folder.0.join("to"));
        std::fs::write(&from, "new").unwrap();
        std::fs::write(&to, "old").unwrap();
        assert_eq!(Files.place(&from, &to).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!((read(&from), read(&to)), ("new".into(), "old".into()));
    }

    #[test]
    fn the_real_bin_takes_a_file() {
        bins("bin", |file| Files.bin(file));
    }

    /// Trims end on GPUI's background threads, which are Windows' thread pool: another
    /// kind than the Recycle Bin wants.
    #[cfg(windows)]
    #[test]
    fn the_real_bin_takes_a_file_from_a_background_thread() {
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
        bins("bin-background", |file| {
            let work = || unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).unwrap();
                let done = Files.bin(file);
                CoUninitialize();
                done
            };
            std::thread::scope(|threads| threads.spawn(work).join()).unwrap()
        });
    }

    /// The system's own bin, on every system: the file leaves its folder and
    /// can be found in the bin.
    fn bins(folder: &str, bin: impl Fn(&Path) -> Result<(), String>) {
        let name = format!("reel-{folder}-test-{}.txt", std::process::id());
        let folder = Folder::new(folder);
        let file = folder.0.join(&name);
        std::fs::write(&file, "original").unwrap();
        bin(&file).unwrap();
        assert!(!file.exists());

        #[cfg(not(target_os = "macos"))]
        {
            let mut found = trash::os_limited::list().unwrap();
            found.retain(|item| item.name.to_string_lossy() == name);
            assert_eq!(found.len(), 1, "it is in the bin, not gone");
            trash::os_limited::purge_all(&found).unwrap();
        }
        #[cfg(target_os = "macos")]
        {
            let binned = PathBuf::from(std::env::var_os("HOME").unwrap()).join(".Trash").join(&name);
            assert_eq!(read(&binned), "original", "it is in the Trash, not gone");
            let _ = std::fs::remove_file(binned);
        }
    }

    /// A file somebody has open the way media players open files is waited for.
    #[cfg(windows)]
    #[test]
    fn an_open_file_counts_as_held() {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = Folder::new("open");
        let file = folder.0.join("a.mp4");
        std::fs::write(&file, "original").unwrap();
        let open = std::fs::OpenOptions::new().read(true).share_mode(1).open(&file).unwrap();
        assert!(Files.busy(&file));
        drop(open);
        assert!(!Files.busy(&file));
    }
}
