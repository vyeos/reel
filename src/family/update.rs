//! Finding, downloading and installing a newer release from GitHub.
//!
//! Everything here blocks: run it on a background thread. It talks to
//! github.com through the system's `curl` (Windows 10 and later, macOS and
//! Linux all ship it), so the apps carry no TLS stack of their own.
//!
//! 1. [`latest`]: the newest version, from where `releases/latest` redirects to.
//! 2. [`download`]: the release file for how this copy was installed (see
//!    [`Install`]), checked against the release's `SHA256SUMS`, in a folder
//!    only this user can get into.
//! 3. [`stage`]: checks it once more and gets the new files ready beside the old.
//! 4. [`Staged::finish`]: swaps them and starts the new version. The caller
//!    asks the windows first ([`super::quit`]) and quits after. Until here
//!    nothing of the installed app was touched.
//!
//! The checksums come from the same release as the files: they catch a broken
//! or swapped download, not a release someone else made.
//!
//! Copies a package manager installed (the .deb and .rpm) and development
//! builds aren't changed: for those an update is only announced.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use sha2::{Digest, Sha256};

use super::AppInfo;
use super::instance::AFTER_UPDATE;

/// How often a running app looks for a release, after a first look soon after it starts.
pub const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
pub const FIRST_CHECK_AFTER: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    /// "0.3.0" or "v0.3.0".
    pub fn parse(text: &str) -> Option<Version> {
        let mut parts = text.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u32>().ok());
        let version = Version(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }

    pub fn current() -> Version {
        Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Version(0, 0, 0))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// How this copy was installed, which decides what an update downloads and how
/// it is put in place.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Install {
    /// The Windows installer: an uninstaller sits next to the exe. Updating
    /// runs the new installer silently, for this user or for all users.
    WindowsSetup { all_users: bool },
    /// The Windows zip: the exe is swapped in place.
    WindowsPortable { exe: PathBuf },
    /// A `.app` bundle on macOS: replaced from the release's disk image.
    MacApp { bundle: PathBuf },
    /// install.sh's copy in `~/.local/bin`: replaced from the release archive.
    LinuxLocal { bin: PathBuf },
    /// A package manager's copy, a development build, or somewhere unknown:
    /// updates are announced, not installed.
    Managed,
}

impl Install {
    pub fn detect() -> Install {
        if cfg!(debug_assertions) {
            return Install::Managed;
        }
        let Ok(exe) = std::env::current_exe() else {
            return Install::Managed;
        };
        let exe = exe.canonicalize().unwrap_or(exe);
        let dir = exe.parent().unwrap_or(Path::new("."));

        if cfg!(windows) {
            if dir.join("unins000.exe").exists() {
                let in_program_files = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
                    .iter()
                    .filter_map(std::env::var_os)
                    .map(PathBuf::from)
                    .any(|pf| exe.starts_with(pf.canonicalize().unwrap_or(pf)));
                return Install::WindowsSetup { all_users: in_program_files };
            }
            return Install::WindowsPortable { exe };
        }

        if cfg!(target_os = "macos") {
            let bundle = exe.ancestors().nth(3).map(Path::to_path_buf);
            let in_bundle = dir.ends_with("Contents/MacOS");
            return match bundle {
                Some(bundle) if in_bundle && bundle.extension().is_some_and(|e| e == "app") => {
                    Install::MacApp { bundle }
                }
                _ => Install::Managed,
            };
        }

        let home_bin = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/bin"));
        match home_bin {
            Some(home_bin) if dir == home_bin => Install::LinuxLocal { bin: exe },
            _ => Install::Managed,
        }
    }

    /// This copy can replace itself.
    pub fn can_install(&self) -> bool {
        !matches!(self, Install::Managed)
    }

    /// The release file this kind of install updates from.
    fn asset(&self, slug: &str) -> Option<String> {
        Some(match self {
            Install::WindowsSetup { .. } => format!("{slug}-windows-x64-setup.exe"),
            Install::WindowsPortable { .. } => format!("{slug}-windows-x64.zip"),
            Install::MacApp { .. } => format!("{slug}-macos.dmg"),
            Install::LinuxLocal { .. } => format!("{slug}-linux-x64.tar.gz"),
            Install::Managed => return None,
        })
    }
}

/// The release page for a version, for copies that can't update themselves.
pub fn release_page(app: &AppInfo, version: Version) -> String {
    format!("https://github.com/{}/releases/tag/v{version}", app.repo)
}

/// A program the system ships, by full path where there is one, so a file of
/// the same name in the working folder is never run instead.
fn system_tool(name: &str) -> Command {
    let mut path = PathBuf::from(name);
    if cfg!(windows) {
        if let Some(root) = std::env::var_os("SystemRoot") {
            let candidate = PathBuf::from(root).join("System32").join(format!("{name}.exe"));
            if candidate.exists() {
                path = candidate;
            }
        }
    } else {
        for dir in ["/usr/bin", "/bin", "/usr/sbin", "/sbin"] {
            let candidate = Path::new(dir).join(name);
            if candidate.exists() {
                path = candidate;
                break;
            }
        }
    }
    let mut command = Command::new(path);
    command.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console flashing up over a GUI app.
        command.creation_flags(0x0800_0000);
    }
    command
}

fn run(command: Command, what: &str) -> Result<String> {
    run_with(command, &[], what)
}

/// Runs it with `input` as what it reads.
fn run_with(mut command: Command, input: &[u8], what: &str) -> Result<String> {
    let failed = || format!("Couldn't run {what}");
    if !input.is_empty() {
        command.stdin(Stdio::piped());
    }
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().with_context(failed)?;
    if let Some(mut stdin) = child.stdin.take() {
        // Cut short, it says so itself when it ends.
        let _ = stdin.write_all(input);
    }
    let output = child.wait_with_output().with_context(failed)?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let line = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
        bail!("{what} failed{}{line}", if line.is_empty() { "" } else { ": " });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn curl(args: &[&str]) -> Command {
    let mut command = system_tool("curl");
    command.args(["--fail", "--silent", "--show-error", "--location", "--proto", "=https", "--connect-timeout", "20"]);
    command.args(args);
    command
}

/// The newest released version: GitHub redirects `releases/latest` to its tag.
pub fn latest(app: &AppInfo) -> Result<Version> {
    let url = format!("https://github.com/{}/releases/latest", app.repo);
    let mut command = curl(&["--head", "--max-time", "30", "--output", NULL, "--write-out", "%{url_effective}"]);
    command.arg(&url);
    let landed = run(command, "The update check").map_err(|_| anyhow!("Couldn't reach GitHub"))?;
    let tag = landed.trim().rsplit_once("/tag/").map(|(_, tag)| tag).ok_or_else(|| anyhow!("No releases yet"))?;
    Version::parse(tag).ok_or_else(|| anyhow!("The latest release ({tag}) has no version number"))
}

const NULL: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// A downloaded, checked update, ready for [`stage`].
#[derive(Clone, Debug)]
pub struct Prepared {
    pub version: Version,
    file: PathBuf,
    sha256: String,
    folder: PathBuf,
    install: Install,
    /// Locked while this app may still install it, so that another one starting
    /// doesn't clear it away.
    _in_use: Arc<File>,
}

/// The folder downloads go to: this user's own, never a shared one such as /tmp.
fn updates_dir() -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let caches = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Caches"))
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|d| d.is_absolute())
            .or_else(|| home().map(|h| h.join(".cache")))
    };
    Some(caches?.join("vyeos").join("updates"))
}

/// Makes `path` a folder only this user can get into. One that is someone
/// else's, or a link to somewhere, is refused.
fn private_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    let made = std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700).create(path);
    #[cfg(not(unix))]
    let made = fs::create_dir(path);
    match made {
        Err(err) if err.kind() != io::ErrorKind::AlreadyExists => return Err(err.into()),
        _ => {}
    }
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        bail!("{} isn't a folder", path.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        // SAFETY: takes nothing and can't fail.
        if meta.uid() != unsafe { geteuid() } {
            bail!("{} belongs to another user", path.display());
        }
        if meta.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// `app`'s folder in `root`, private, and held for this app alone until the
/// file returned is dropped: a download starting and the clearing away of old
/// ones don't meet.
fn work_dir(app: &AppInfo, root: &Path) -> Result<(PathBuf, File)> {
    private_dir(root)?;
    let dir = root.join(app.slug);
    private_dir(&dir)?;
    let lock = File::options().create(true).truncate(false).write(true).open(dir.join("lock"))?;
    lock.lock()?;
    Ok((dir, lock))
}

const IN_USE: &str = "in-use";

/// A new folder for one download, and the lock that says it is wanted.
fn download_dir(app: &AppInfo, root: &Path, version: Version) -> Result<(PathBuf, Arc<File>)> {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let (dir, _held) = work_dir(app, root)?;
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let folder = dir.join(format!("{version}-{}-{count}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    private_dir(&folder)?;
    let in_use = File::create_new(folder.join(IN_USE))?;
    in_use.lock()?;
    Ok((folder, Arc::new(in_use)))
}

/// Downloads the release file for this install and checks it against the
/// release's SHA256SUMS.
pub fn download(app: &AppInfo, version: Version, install: &Install) -> Result<Prepared> {
    let asset = install.asset(app.slug).ok_or_else(|| anyhow!("This copy can't update itself"))?;
    let root = updates_dir().ok_or_else(|| anyhow!("There is no folder for the download"))?;
    let (folder, in_use) = download_dir(app, &root, version).context("Couldn't make a folder for the download")?;
    let base = format!("https://github.com/{}/releases/download/v{version}", app.repo);

    let fetch = |name: &str| -> Result<PathBuf> {
        let target = folder.join(name);
        let mut command = curl(&["--retry", "2", "--max-time", "1800", "--output"]);
        command.arg(&target).arg(format!("{base}/{name}"));
        run(command, "The download").map_err(|_| anyhow!("Couldn't download {name}"))?;
        Ok(target)
    };

    let sums = fs::read_to_string(fetch("SHA256SUMS")?).context("Couldn't read the checksums")?;
    let sha256 = checksum(&sums, &asset).ok_or_else(|| anyhow!("The release lists no checksum for {asset}"))?;
    let prepared = Prepared { version, file: fetch(&asset)?, sha256, folder, install: install.clone(), _in_use: in_use };
    prepared.open()?;
    Ok(prepared)
}

/// The checksum of `asset` in a SHA256SUMS file: "<hash>  <name>" lines.
fn checksum(sums: &str, asset: &str) -> Option<String> {
    sums.lines()
        .filter_map(|line| line.split_once(char::is_whitespace))
        .find(|(_, name)| name.trim().trim_start_matches('*') == asset)
        .map(|(sum, _)| sum.to_ascii_lowercase())
}

/// What is copied into this goes through the hash.
struct Feed<'a>(&'a mut Sha256);

impl Write for Feed<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Prepared {
    /// Opens the download if it is, right now, what the release lists. On
    /// Windows nobody can change or replace it while the file is open;
    /// elsewhere, use what is read from it and not its path again.
    fn open(&self) -> Result<File> {
        let mut options = File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_SHARE_READ: others may read it, not write, rename or delete.
            options.share_mode(1);
        }
        let mut file = options.open(&self.file).context("Couldn't read the download")?;
        let mut hash = Sha256::new();
        io::copy(&mut file, &mut Feed(&mut hash)).context("Couldn't read the download")?;
        self.compare(hash)?;
        file.rewind()?;
        Ok(file)
    }

    fn compare(&self, hash: Sha256) -> Result<()> {
        let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if actual != self.sha256 {
            bail!("The download didn't match its checksum");
        }
        Ok(())
    }

    /// The checked download, in memory.
    fn read(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.open()?.read_to_end(&mut bytes).context("Couldn't read the download")?;
        // What was just read, not what was there a moment before.
        self.compare(Sha256::new_with_prefix(&bytes))?;
        Ok(bytes)
    }

    /// An empty folder beside the download.
    fn unpacked(&self) -> Result<PathBuf> {
        let folder = self.folder.join("unpacked");
        let _ = fs::remove_dir_all(&folder);
        private_dir(&folder)?;
        Ok(folder)
    }
}

/// A new file next to the one it takes the place of.
#[derive(Debug)]
struct Swap {
    new: PathBuf,
    target: PathBuf,
}

/// `name.ext` beside `path`, as "name.ext.new".
fn beside(path: &Path, ending: &str) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!("{name}.{ending}"))
}

/// An update with everything slow done: only [`Staged::finish`] is left.
/// Dropped before that, it takes its files away again.
#[derive(Debug)]
pub struct Staged {
    how: How,
    /// The files are in place: nothing to take away.
    done: bool,
}

#[derive(Debug)]
enum How {
    /// Run the installer; it is open, so it stays what was checked.
    Setup { installer: PathBuf, all_users: bool, _open: File },
    /// Put these in place, the app itself last, and start it.
    Swaps(Vec<Swap>),
    /// The same with a whole bundle.
    Bundle(Swap),
}

/// Checks the download again and gets the new files ready beside the old ones,
/// without touching those.
pub fn stage(app: &AppInfo, prepared: &Prepared) -> Result<Staged> {
    let how = match &prepared.install {
        Install::WindowsSetup { all_users } => {
            How::Setup { installer: prepared.file.clone(), all_users: *all_users, _open: prepared.open()? }
        }
        Install::WindowsPortable { exe } => {
            let open = prepared.open()?;
            let unpacked = prepared.unpacked()?;
            let mut tar = system_tool("tar");
            tar.arg("-xf").arg(&prepared.file).arg("-C").arg(&unpacked);
            run(tar, "Unpacking the update")?;
            drop(open);
            let folder = exe.parent().ok_or_else(|| anyhow!("The app has no folder"))?;
            stage_files(app, &unpacked, &format!("{}.exe", app.slug), exe, folder)?
        }
        Install::LinuxLocal { bin } => {
            let unpacked = prepared.unpacked()?;
            let mut tar = system_tool("tar");
            tar.arg("-xzf").arg("-").arg("-C").arg(&unpacked);
            run_with(tar, &prepared.read()?, "Unpacking the update")?;
            // `~/.local/lib/<app>`, where install.sh puts it.
            let prefix = bin.parent().and_then(Path::parent).ok_or_else(|| anyhow!("The app has no folder"))?;
            let libraries = prefix.join("lib").join(app.slug);
            stage_files(app, &unpacked.join(app.slug), app.slug, bin, &libraries)?
        }
        Install::MacApp { bundle } => {
            let mount = prepared.folder.join("mount");
            fs::create_dir_all(&mount)?;
            // The folder is private and the file was just checked.
            drop(prepared.open()?);
            let mut attach = system_tool("hdiutil");
            attach.args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"]).arg(&mount);
            attach.arg(&prepared.file);
            run(attach, "Opening the disk image")?;
            let copied = stage_bundle(&mount, bundle);
            let mut detach = system_tool("hdiutil");
            detach.args(["detach", "-quiet"]).arg(&mount);
            let _ = detach.output();
            How::Bundle(copied?)
        }
        Install::Managed => bail!("This copy can't update itself"),
    };
    Ok(Staged { how, done: false })
}

/// The app's library and the app itself from an unpacked release.
fn stage_files(app: &AppInfo, from: &Path, name: &str, target: &Path, libraries: &Path) -> Result<How> {
    if !from.join(name).is_file() {
        bail!("The update has no {name}");
    }
    // Taken away again if anything below fails.
    let mut staged = Staged { how: How::Swaps(Vec::new()), done: false };
    let How::Swaps(swaps) = &mut staged.how else { unreachable!() };
    if let Some(library) = app.library {
        let library = format!("{}{library}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
        let (new, old) = (from.join(&library), libraries.join(&library));
        if new.is_file() && !same_contents(&new, &old) {
            fs::create_dir_all(libraries)?;
            swaps.push(Swap { new: beside(&old, "new"), target: old });
            copy_synced(&new, &swaps[0].new, 0o644).with_context(|| format!("Couldn't copy the new {library}"))?;
        }
    }
    swaps.push(Swap { new: beside(target, "new"), target: target.to_path_buf() });
    copy_synced(&from.join(name), &beside(target, "new"), 0o755).context("Couldn't copy the new version")?;
    Ok(std::mem::replace(&mut staged.how, How::Swaps(Vec::new())))
}

fn stage_bundle(mount: &Path, bundle: &Path) -> Result<Swap> {
    let source = fs::read_dir(mount)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or_else(|| anyhow!("The disk image has no app in it"))?;
    let parent = bundle.parent().ok_or_else(|| anyhow!("The app has no folder"))?;
    let name = bundle.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let new = parent.join(format!(".{name}.update"));
    let _ = fs::remove_dir_all(&new);
    let mut ditto = system_tool("ditto");
    ditto.arg(&source).arg(&new);
    if let Err(err) = run(ditto, "Copying the new version") {
        let _ = fs::remove_dir_all(&new);
        return Err(err);
    }
    Ok(Swap { new, target: bundle.to_path_buf() })
}

fn same_contents(a: &Path, b: &Path) -> bool {
    let size = |p: &Path| fs::metadata(p).ok().map(|m| m.len());
    size(a).is_some() && size(a) == size(b) && matches!((fs::read(a), fs::read(b)), (Ok(a), Ok(b)) if a == b)
}

fn copy_synced(from: &Path, to: &Path, mode: u32) -> io::Result<()> {
    let _ = fs::remove_file(to);
    let mut file = File::create_new(to)?;
    io::copy(&mut File::open(from)?, &mut file)?;
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode))?;
    #[cfg(not(unix))]
    let _ = mode;
    file.sync_all()
}

impl Staged {
    /// Puts the new version in place and starts it: quit right after. It waits
    /// for this one to be gone. If any of it fails, the old version is back
    /// where it was.
    pub fn finish(mut self) -> Result<()> {
        if let How::Setup { installer, all_users, .. } = &self.how {
            // The installer closes this app if it's still running, upgrades in
            // place (same AppId) and, asked to with /RELAUNCH=1, starts it again.
            let mut command = Command::new(installer);
            command.args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-", "/RELAUNCH=1"]);
            command.arg(if *all_users { "/ALLUSERS" } else { "/CURRENTUSER" });
            command.spawn().context("Couldn't start the installer")?;
            return Ok(());
        }
        self.place()?;
        let started = match &self.how {
            How::Swaps(swaps) => match swaps.last() {
                Some(app) => Command::new(&app.target).arg(AFTER_UPDATE).spawn().map(drop).map_err(Into::into),
                None => Ok(()),
            },
            How::Bundle(swap) => {
                let mut open = system_tool("open");
                open.arg("-n").arg(&swap.target).args(["--args", AFTER_UPDATE]);
                run(open, "Starting it").map(drop)
            }
            How::Setup { .. } => Ok(()),
        };
        if let Err(err) = started {
            for swap in self.swaps().iter().rev() {
                put_back(swap);
            }
            return Err(err).context("Couldn't start the new version");
        }
        if !cfg!(windows) {
            // Windows holds on to what is running: cleared on the next start.
            for swap in self.swaps() {
                remove(&beside(&swap.target, "old"));
            }
        }
        Ok(())
    }

    fn swaps(&self) -> &[Swap] {
        match &self.how {
            How::Setup { .. } => &[],
            How::Swaps(swaps) => swaps,
            How::Bundle(swap) => std::slice::from_ref(swap),
        }
    }

    /// Every new file in the place of its old one, or none.
    fn place(&mut self) -> Result<()> {
        for (i, swap) in self.swaps().iter().enumerate() {
            if let Err(err) = put_in_place(swap) {
                for swap in self.swaps()[..i].iter().rev() {
                    put_back(swap);
                }
                return Err(err).context("Couldn't put the new version in place");
            }
        }
        self.done = true;
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.done {
            for swap in self.swaps() {
                remove(&swap.new);
            }
        }
    }
}

fn remove(path: &Path) {
    let _ = if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) };
}

/// The old one stays beside it until the new version has started: a program
/// that is running can be renamed on every system, but not overwritten on
/// Windows.
fn put_in_place(Swap { new, target }: &Swap) -> io::Result<()> {
    let old = beside(target, "old");
    remove(&old);
    if cfg!(unix) && target.is_file() && fs::hard_link(target, &old).is_ok() {
        // Never a moment without the program.
        return fs::rename(new, target).inspect_err(|_| remove(&old));
    }
    if target.exists() {
        fs::rename(target, &old)?;
    }
    fs::rename(new, target).inspect_err(|_| {
        let _ = fs::rename(&old, target);
    })
}

fn put_back(Swap { target, .. }: &Swap) {
    let old = beside(target, "old");
    if old.exists() {
        if target.is_dir() {
            remove(target);
        }
        let _ = fs::rename(&old, target);
    } else {
        // It is new in this version.
        remove(target);
    }
}

/// As the app starts: removes what the last update moved aside, and downloads
/// no running app still means to install.
pub fn clean_up(app: &AppInfo) {
    if let Install::WindowsPortable { exe } = Install::detect() {
        remove(&beside(&exe, "old"));
        if let Some(library) = app.library {
            remove(&beside(&exe.with_file_name(format!("{library}.dll")), "old"));
        }
    }
    if let Some(root) = updates_dir().filter(|d| d.join(app.slug).is_dir()) {
        let _ = clear_downloads(app, &root);
    }
    // Where versions before 2.2 put them; the folder may be anyone's.
    let shared = std::env::temp_dir().join("vyeos-updates");
    if shared.is_dir() && private_dir(&shared).is_ok() {
        remove(&shared.join(app.slug));
    }
}

fn clear_downloads(app: &AppInfo, root: &Path) -> Result<()> {
    let (dir, _held) = work_dir(app, root)?;
    for folder in fs::read_dir(dir)?.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        let wanted = File::options()
            .write(true)
            .open(folder.join(IN_USE))
            .is_ok_and(|f| matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock)));
        if !wanted {
            remove(&folder);
        }
    }
    Ok(())
}

fn prefs_file() -> Option<PathBuf> {
    Some(super::dir()?.join("updates.txt"))
}

/// Whether the apps look for updates on their own. On unless turned off; one
/// switch for the whole family.
pub fn auto_enabled() -> bool {
    let Some(text) = prefs_file().and_then(|p| std::fs::read_to_string(p).ok()) else {
        return true;
    };
    !super::pairs(&text).any(|(k, v)| k == "automatic" && v == "off")
}

pub fn set_auto_enabled(on: bool) -> std::io::Result<()> {
    let path = prefs_file().ok_or_else(|| std::io::Error::other("no settings folder"))?;
    super::write_file(&path, &format!("automatic = {}\n", if on { "on" } else { "off" }))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{APP, Folder};
    use super::*;

    #[test]
    fn versions_parse_and_order() {
        assert_eq!(Version::parse("v0.3.0"), Some(Version(0, 3, 0)));
        assert_eq!(Version::parse("1.10.2"), Some(Version(1, 10, 2)));
        assert_eq!(Version::parse("1.2"), None);
        assert_eq!(Version::parse("1.2.3.4"), None);
        assert_eq!(Version::parse("v1.2.x"), None);
        assert!(Version(0, 10, 0) > Version(0, 9, 9));
        assert!(Version(1, 0, 0) > Version(0, 99, 99));
        assert_eq!(Version(0, 3, 1).to_string(), "0.3.1");
    }

    #[test]
    fn each_install_updates_from_its_own_file() {
        let asset = |install: Install| install.asset("still");
        assert_eq!(asset(Install::WindowsSetup { all_users: false }).as_deref(), Some("still-windows-x64-setup.exe"));
        assert_eq!(asset(Install::WindowsPortable { exe: "s.exe".into() }).as_deref(), Some("still-windows-x64.zip"));
        assert_eq!(asset(Install::MacApp { bundle: "S.app".into() }).as_deref(), Some("still-macos.dmg"));
        assert_eq!(asset(Install::LinuxLocal { bin: "s".into() }).as_deref(), Some("still-linux-x64.tar.gz"));
        assert_eq!(asset(Install::Managed), None);
    }

    #[test]
    fn checksums_are_found_by_name() {
        let sums = "AB12  still-macos.dmg\ncd34 *still-linux-x64.tar.gz\n";
        assert_eq!(checksum(sums, "still-macos.dmg").as_deref(), Some("ab12"));
        assert_eq!(checksum(sums, "still-linux-x64.tar.gz").as_deref(), Some("cd34"));
        assert_eq!(checksum(sums, "linux-x64.tar.gz"), None);
    }

    /// A download as it is after [`download`], with `file` as what came.
    fn prepared(root: &Path, install: Install, file: &Path) -> Prepared {
        let (folder, in_use) = download_dir(&APP, root, Version(9, 0, 0)).unwrap();
        let target = folder.join(file.file_name().unwrap());
        fs::copy(file, &target).unwrap();
        let sha256 = Sha256::digest(fs::read(file).unwrap()).iter().map(|b| format!("{b:02x}")).collect();
        Prepared { version: Version(9, 0, 0), file: target, sha256, folder, install, _in_use: in_use }
    }

    #[test]
    fn a_ready_update_outlives_another_start() {
        let folder = Folder::new("update-ready");
        let root = folder.path().join("updates");
        fs::write(folder.path().join("a.zip"), "new").unwrap();
        let ready = prepared(&root, Install::Managed, &folder.path().join("a.zip"));
        clear_downloads(&APP, &root).unwrap();
        assert!(ready.open().is_ok(), "it is still wanted");
        let left = ready.folder.clone();
        drop(ready);
        // A program that another test starts has a copy of the lock until it runs.
        let soon = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while left.exists() && std::time::Instant::now() < soon {
            clear_downloads(&APP, &root).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!left.exists(), "nobody wants it any more");
    }

    #[test]
    fn a_download_changed_after_the_check_is_refused() {
        let folder = Folder::new("update-changed");
        fs::write(folder.path().join("setup.exe"), "good").unwrap();
        let install = Install::WindowsSetup { all_users: false };
        let ready = prepared(&folder.path().join("updates"), install, &folder.path().join("setup.exe"));
        assert!(stage(&APP, &ready).is_ok());
        fs::write(&ready.file, "evil").unwrap();
        let err = stage(&APP, &ready).unwrap_err();
        assert!(err.to_string().contains("checksum"), "{err}");
        assert!(ready.read().is_err());
    }

    /// Between the check and the installer running, the file can't be swapped.
    #[cfg(windows)]
    #[test]
    fn a_checked_installer_is_held() {
        let folder = Folder::new("update-held");
        fs::write(folder.path().join("setup.exe"), "good").unwrap();
        let install = Install::WindowsSetup { all_users: false };
        let ready = prepared(&folder.path().join("updates"), install, &folder.path().join("setup.exe"));
        let staged = stage(&APP, &ready).unwrap();
        assert!(fs::write(&ready.file, "evil").is_err());
        assert!(fs::remove_file(&ready.file).is_err());
        assert!(fs::rename(&ready.file, ready.file.with_extension("bak")).is_err());
        drop(staged);
        assert!(fs::write(&ready.file, "free").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn the_download_folder_is_private() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
        let folder = Folder::new("update-private");
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;

        let (dir, lock) = work_dir(&APP, &folder.path().join("updates")).unwrap();
        drop(lock);
        assert_eq!((mode(&dir), mode(dir.parent().unwrap())), (0o700, 0o700));

        // One that was open to others is closed; a link is not followed.
        let open = folder.path().join("open");
        fs::create_dir(&open).unwrap();
        fs::set_permissions(&open, fs::Permissions::from_mode(0o777)).unwrap();
        private_dir(&open).unwrap();
        assert_eq!(mode(&open), 0o700);
        symlink(&open, folder.path().join("link")).unwrap();
        assert!(private_dir(&folder.path().join("link")).is_err());

        // Someone else's: root can make one, others have the system's.
        let theirs = folder.path().join("theirs");
        fs::create_dir(&theirs).unwrap();
        let theirs = if std::os::unix::fs::chown(&theirs, Some(65534), None).is_ok() { theirs } else { "/usr".into() };
        if fs::metadata(&theirs).unwrap().uid() != fs::metadata(&open).unwrap().uid() {
            assert!(private_dir(&theirs).unwrap_err().to_string().contains("another user"));
        }
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn library() -> String {
        format!("{}extra{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX)
    }

    /// The whole way for install.sh's copy: the program and its library are
    /// replaced together, and the new one starts knowing that it is one.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_linux_update_replaces_the_app_and_its_library() {
        let folder = Folder::new("update-linux");
        let release = folder.path().join("release");
        let said = folder.path().join("said");
        write(&release.join("testing/testing"), &format!("#!/bin/sh\necho \"$1\" > '{}'\n", said.display()));
        write(&release.join("testing").join(library()), "new library");
        let archive = folder.path().join("testing-linux-x64.tar.gz");
        let mut tar = system_tool("tar");
        tar.arg("-czf").arg(&archive).arg("-C").arg(&release).arg("testing");
        run(tar, "tar").unwrap();

        let bin = folder.path().join("home/bin/testing");
        let installed = folder.path().join("home/lib/testing").join(library());
        write(&bin, "old");
        write(&installed, "old library");
        let ready = prepared(&folder.path().join("updates"), Install::LinuxLocal { bin: bin.clone() }, &archive);

        // Not wanted after all: as if nothing had been.
        drop(stage(&APP, &ready).unwrap());
        assert_eq!(fs::read_dir(bin.parent().unwrap()).unwrap().count(), 1);
        assert_eq!(fs::read_to_string(&bin).unwrap(), "old");

        stage(&APP, &ready).unwrap().finish().unwrap();
        assert!(fs::read_to_string(&bin).unwrap().starts_with("#!/bin/sh"));
        assert_eq!(fs::read_to_string(&installed).unwrap(), "new library");
        assert_eq!(fs::read_dir(bin.parent().unwrap()).unwrap().count(), 1, "nothing left beside it");
        for _ in 0..100 {
            if fs::read_to_string(&said).is_ok_and(|s| s.ends_with('\n')) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(fs::read_to_string(&said).unwrap().trim(), AFTER_UPDATE);
    }

    /// The zip's way, on the system it is for, with a program that is running.
    #[cfg(windows)]
    #[test]
    fn a_portable_update_replaces_a_running_app() {
        let folder = Folder::new("update-portable");
        let release = folder.path().join("release");
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        fs::create_dir_all(&release).unwrap();
        fs::copy(system.join("where.exe"), release.join("testing.exe")).unwrap();
        write(&release.join(library()), "new library");
        let archive = folder.path().join("testing-windows-x64.zip");
        let mut tar = system_tool("tar");
        tar.arg("-a").arg("-cf").arg(&archive).arg("-C").arg(&release).args(["testing.exe", &library()]);
        run(tar, "tar").unwrap();

        let exe = folder.path().join("app/testing.exe");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::copy(system.join("PING.EXE"), &exe).unwrap();
        write(&exe.with_file_name(library()), "old library");
        let mut running = Command::new(&exe).args(["-n", "30", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();

        let install = Install::WindowsPortable { exe: exe.clone() };
        let ready = prepared(&folder.path().join("updates"), install, &archive);
        let done = stage(&APP, &ready).and_then(Staged::finish);
        let alive = running.try_wait().unwrap().is_none();
        let _ = running.kill();
        let _ = running.wait();
        done.unwrap();
        assert!(alive, "the old one ran all along");
        assert!(same_contents(&exe, &system.join("where.exe")));
        assert_eq!(fs::read_to_string(exe.with_file_name(library())).unwrap(), "new library");
    }

    /// The disk image's way, up to starting it: a bundle made of a script isn't one `open` starts.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_update_replaces_the_bundle() {
        let folder = Folder::new("update-mac");
        let release = folder.path().join("release");
        write(&release.join("Testing.app/Contents/MacOS/testing"), "new");
        let image = folder.path().join("testing-macos.dmg");
        let mut create = system_tool("hdiutil");
        create.args(["create", "-volname", "Testing", "-ov", "-format", "UDZO", "-srcfolder"]).arg(&release).arg(&image);
        run(create, "hdiutil").unwrap();

        let bundle = folder.path().join("Applications/Testing.app");
        write(&bundle.join("Contents/MacOS/testing"), "old");
        let install = Install::MacApp { bundle: bundle.clone() };
        let ready = prepared(&folder.path().join("updates"), install, &image);
        let mut staged = stage(&APP, &ready).unwrap();
        assert_eq!(fs::read_to_string(bundle.join("Contents/MacOS/testing")).unwrap(), "old");
        staged.place().unwrap();
        assert_eq!(fs::read_to_string(bundle.join("Contents/MacOS/testing")).unwrap(), "new");
    }

    /// The app can't be replaced: its library, already in place, goes back.
    #[test]
    fn half_an_update_is_undone() {
        let folder = Folder::new("update-undone");
        let (lib, app) = (folder.path().join("lib"), folder.path().join("app"));
        for (path, text) in [(&lib, "old lib"), (&app, "old app")] {
            write(path, text);
        }
        write(&beside(&lib, "new"), "new lib");
        // No new app beside the old one.
        let swaps = [&lib, &app].map(|p| Swap { new: beside(p, "new"), target: p.clone() });
        let mut staged = Staged { how: How::Swaps(swaps.into()), done: false };
        assert!(staged.place().is_err());
        assert_eq!(fs::read_to_string(&lib).unwrap(), "old lib");
        assert_eq!(fs::read_to_string(&app).unwrap(), "old app");
    }
}
