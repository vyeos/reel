//! Finding, downloading and installing a newer release from GitHub.
//!
//! Everything here blocks: run it on a background thread. It talks to
//! github.com through the system's `curl` (Windows 10 and later, macOS and
//! Linux all ship it), so the apps carry no TLS stack of their own.
//!
//! 1. [`latest`]: the newest version, from where `releases/latest` redirects to.
//! 2. [`download`]: the release file for how this copy was installed (see
//!    [`Install`]), checked against the release's `SHA256SUMS`.
//! 3. [`apply`]: hands over to the installer, or swaps the files in place, and
//!    starts the new version. The caller then quits.
//!
//! Copies a package manager installed (the .deb and .rpm) and development
//! builds aren't changed: for those an update is only announced.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use sha2::{Digest, Sha256};

use super::AppInfo;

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

fn run(mut command: Command, what: &str) -> Result<String> {
    let output = command.output().with_context(|| format!("Couldn't run {what}"))?;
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

/// A downloaded, checked update, ready for [`apply`].
#[derive(Clone, Debug)]
pub struct Prepared {
    pub version: Version,
    file: PathBuf,
    folder: PathBuf,
    install: Install,
}

fn work_dir(app: &AppInfo) -> PathBuf {
    std::env::temp_dir().join("vyeos-updates").join(app.slug)
}

/// Downloads the release file for this install and checks it against the
/// release's SHA256SUMS.
pub fn download(app: &AppInfo, version: Version, install: &Install) -> Result<Prepared> {
    let asset = install.asset(app.slug).ok_or_else(|| anyhow!("This copy can't update itself"))?;
    let folder = work_dir(app).join(version.to_string());
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).context("Couldn't make a folder for the download")?;
    let base = format!("https://github.com/{}/releases/download/v{version}", app.repo);

    let fetch = |name: &str| -> Result<PathBuf> {
        let target = folder.join(name);
        let mut command = curl(&["--retry", "2", "--max-time", "1800", "--output"]);
        command.arg(&target).arg(format!("{base}/{name}"));
        run(command, "The download").map_err(|_| anyhow!("Couldn't download {name}"))?;
        Ok(target)
    };

    let sums = std::fs::read_to_string(fetch("SHA256SUMS")?).context("Couldn't read the checksums")?;
    let expected = sums
        .lines()
        .filter_map(|line| line.split_once(char::is_whitespace))
        .find(|(_, name)| name.trim().trim_start_matches('*') == asset)
        .map(|(sum, _)| sum.to_ascii_lowercase())
        .ok_or_else(|| anyhow!("The release lists no checksum for {asset}"))?;

    let file = fetch(&asset)?;
    let bytes = std::fs::read(&file).context("Couldn't read the download")?;
    let actual: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if actual != expected {
        let _ = std::fs::remove_file(&file);
        bail!("The download didn't match its checksum");
    }
    Ok(Prepared { version, file, folder, install: install.clone() })
}

/// Puts the update in place and starts it. The caller quits straight after,
/// which is also what lets the installer replace the running exe.
pub fn apply(app: &AppInfo, prepared: &Prepared) -> Result<()> {
    match &prepared.install {
        Install::WindowsSetup { all_users } => {
            // The installer closes this app if it's still running, upgrades in
            // place (same AppId) and, asked to with /RELAUNCH=1, starts it again.
            let mut command = Command::new(&prepared.file);
            command.args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-", "/RELAUNCH=1"]);
            command.arg(if *all_users { "/ALLUSERS" } else { "/CURRENTUSER" });
            command.spawn().context("Couldn't start the installer")?;
        }
        Install::WindowsPortable { exe } => {
            let unpacked = prepared.folder.join("unpacked");
            std::fs::create_dir_all(&unpacked)?;
            let mut tar = system_tool("tar");
            tar.arg("-xf").arg(&prepared.file).arg("-C").arg(&unpacked);
            run(tar, "Unpacking the update")?;
            let new_exe = unpacked.join(format!("{}.exe", app.slug));
            if !new_exe.exists() {
                bail!("The update has no {}.exe", app.slug);
            }
            // A running exe can be renamed but not overwritten: move it aside
            // (cleared on the next start), then put the new one in its place.
            let old = exe.with_extension("exe.old");
            let _ = std::fs::remove_file(&old);
            std::fs::rename(exe, &old).context("Couldn't move the old version aside")?;
            if let Err(err) = std::fs::copy(&new_exe, exe) {
                let _ = std::fs::rename(&old, exe);
                return Err(err).context("Couldn't put the new version in place");
            }
            Command::new(exe).spawn().context("Couldn't start the new version")?;
        }
        Install::MacApp { bundle } => {
            let mount = prepared.folder.join("mount");
            std::fs::create_dir_all(&mount)?;
            let mut attach = system_tool("hdiutil");
            attach.args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"]).arg(&mount);
            attach.arg(&prepared.file);
            run(attach, "Opening the disk image")?;
            let copied = (|| -> Result<()> {
                let source = std::fs::read_dir(&mount)?
                    .flatten()
                    .map(|e| e.path())
                    .find(|p| p.extension().is_some_and(|e| e == "app"))
                    .ok_or_else(|| anyhow!("The disk image has no app in it"))?;
                let parent = bundle.parent().ok_or_else(|| anyhow!("The app has no folder"))?;
                let name = bundle.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let staged = parent.join(format!(".{name}.update"));
                let old = parent.join(format!(".{name}.old"));
                let _ = std::fs::remove_dir_all(&staged);
                let _ = std::fs::remove_dir_all(&old);
                let mut ditto = system_tool("ditto");
                ditto.arg(&source).arg(&staged);
                run(ditto, "Copying the new version")?;
                std::fs::rename(bundle, &old).context("Couldn't move the old version aside")?;
                if let Err(err) = std::fs::rename(&staged, bundle) {
                    let _ = std::fs::rename(&old, bundle);
                    return Err(err).context("Couldn't put the new version in place");
                }
                let _ = std::fs::remove_dir_all(&old);
                Ok(())
            })();
            let mut detach = system_tool("hdiutil");
            detach.args(["detach", "-quiet"]).arg(&mount);
            let _ = detach.output();
            copied?;
            let mut open = system_tool("open");
            open.arg("-n").arg(bundle);
            open.spawn().context("Couldn't start the new version")?;
        }
        Install::LinuxLocal { bin } => {
            let unpacked = prepared.folder.join("unpacked");
            std::fs::create_dir_all(&unpacked)?;
            let mut tar = system_tool("tar");
            tar.arg("-xzf").arg(&prepared.file).arg("-C").arg(&unpacked);
            run(tar, "Unpacking the update")?;
            let new_bin = unpacked.join(app.slug).join(app.slug);
            if !new_bin.exists() {
                bail!("The update has no {} program", app.slug);
            }
            // Renaming over a running program is fine on Linux: it keeps the old file open.
            let staged = bin.with_extension("new");
            std::fs::copy(&new_bin, &staged).context("Couldn't copy the new version")?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
            }
            std::fs::rename(&staged, bin).context("Couldn't put the new version in place")?;
            Command::new(bin).spawn().context("Couldn't start the new version")?;
        }
        Install::Managed => bail!("This copy can't update itself"),
    }
    Ok(())
}

/// After an update: removes the old exe a portable update moved aside, and
/// the downloads.
pub fn clean_up(app: &AppInfo) {
    if let Install::WindowsPortable { exe } = Install::detect() {
        let _ = std::fs::remove_file(exe.with_extension("exe.old"));
    }
    let _ = std::fs::remove_dir_all(work_dir(app));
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
}
