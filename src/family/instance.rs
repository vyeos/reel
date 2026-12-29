//! One running app at a time, like a browser: opening a file while the app
//! runs hands it to the running one, which shows it at once, instead of
//! starting a second app with its own window, graphics and update check.
//!
//! The first takes an exclusive lock on `instance.lock` in the settings folder,
//! listens on a localhost port, and writes the port, a random token, its
//! process id and its version to `instance.txt`. A later one finds the lock
//! taken, sends its files (or nothing, for "a new window") to that port, and
//! exits. The system drops the lock when the first exits, however it exits.
//!
//! After an update the new version starts while the old one is still on its
//! way out. It must not hand over to that one: see [`AFTER_UPDATE`].
//!
//! Anything that goes wrong falls back to running on its own.

use std::{
    ffi::OsString,
    fs::{self, File},
    hash::{BuildHasher, Hasher},
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use super::AppInfo;

/// What the running app is asked to do: open these files, or with none, a new window.
pub type Request = Vec<PathBuf>;

/// The argument [`super::update`] starts a new version with: wait for the old
/// one to be gone, however long its goodbyes take within reason.
pub const AFTER_UPDATE: &str = "--after-update";

const WAIT_FOR_OLD: Duration = Duration::from_secs(20);
/// Versions that didn't pass [`AFTER_UPDATE`] yet, nor write their own number.
const WAIT_FOR_OLDER: Duration = Duration::from_secs(4);

/// The command line, understood.
#[derive(Debug, PartialEq)]
pub struct Launch {
    /// The files to open, absolute: the running app may be in another folder.
    pub paths: Vec<PathBuf>,
    after_update: bool,
}

impl Launch {
    pub fn from_args() -> Launch {
        Launch::parse(std::env::args_os().skip(1))
    }

    fn parse(args: impl Iterator<Item = OsString>) -> Launch {
        let mut launch = Launch { paths: Vec::new(), after_update: false };
        for arg in args {
            if arg == AFTER_UPDATE {
                launch.after_update = true;
            } else {
                launch.paths.push(std::path::absolute(&arg).unwrap_or_else(|_| arg.into()));
            }
        }
        launch
    }
}

/// Becomes the running app, or hands `launch` to the one already running and
/// returns `false`: exit then. Later launches arrive in `requests`. `folder` is
/// where the lock is kept: the same for every copy of the app this user runs.
pub fn claim(app: &AppInfo, folder: Option<PathBuf>, launch: &Launch, requests: flume::Sender<Request>) -> bool {
    let Some(folder) = folder else { return true };
    if fs::create_dir_all(&folder).is_err() {
        return true;
    }
    let Ok(lock) = File::options().create(true).truncate(false).write(true).open(folder.join("instance.lock")) else {
        return true;
    };
    let wait = if launch.after_update {
        WAIT_FOR_OLD
    } else if launch.paths.is_empty() && Running::read(&folder).is_some_and(|r| r.version.is_none()) {
        WAIT_FOR_OLDER
    } else {
        Duration::ZERO
    };
    match take(&lock, wait) {
        Some(true) => {
            if listen(app, &folder, requests) {
                // Held until the process exits.
                std::mem::forget(lock);
            }
            true
        }
        Some(false) => !forward(app, &folder, &launch.paths),
        None => true,
    }
}

/// Takes the lock, trying for as long as `wait`. `None`: no way to tell.
fn take(lock: &File, wait: Duration) -> Option<bool> {
    let deadline = Instant::now() + wait;
    loop {
        match lock.try_lock() {
            Ok(()) => return Some(true),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(fs::TryLockError::WouldBlock) => return Some(false),
            Err(fs::TryLockError::Error(_)) => return None,
        }
    }
}

/// `instance.txt`: how to reach the running app.
struct Running {
    port: u16,
    token: String,
    pid: u32,
    /// Leaf 2.1 and earlier didn't say.
    version: Option<String>,
}

impl Running {
    fn read(folder: &Path) -> Option<Running> {
        let text = fs::read_to_string(folder.join("instance.txt")).ok()?;
        let mut fields = text.split_whitespace();
        Some(Running {
            port: fields.next()?.parse().ok()?,
            token: fields.next()?.to_string(),
            pid: fields.next()?.parse().ok()?,
            version: fields.next().map(str::to_string),
        })
    }

    /// Written whole, then renamed, so a reader never sees half of it.
    fn write(&self, folder: &Path) -> std::io::Result<()> {
        let tmp = folder.join("instance.txt.tmp");
        let version = self.version.as_deref().unwrap_or_default();
        write_private(&tmp, &format!("{} {} {} {version}\n", self.port, self.token, self.pid))?;
        fs::rename(&tmp, folder.join("instance.txt"))
    }
}

/// The token is for this user alone.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let _ = fs::remove_file(path);
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())
}

fn greeting(app: &AppInfo) -> String {
    format!("{}-open-1", app.slug)
}

fn listen(app: &AppInfo, folder: &Path, requests: flume::Sender<Request>) -> bool {
    let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) else { return false };
    let Ok(address) = listener.local_addr() else { return false };
    let running = Running {
        port: address.port(),
        token: random_token(),
        pid: std::process::id(),
        version: Some(env!("CARGO_PKG_VERSION").into()),
    };
    if running.write(folder).is_err() {
        return false;
    }
    let first = format!("{} {}", greeting(app), running.token);
    std::thread::Builder::new()
        .name(format!("{}-instance", app.slug))
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                if let Some(request) = read_request(stream, &first)
                    && requests.send(request).is_err()
                {
                    break;
                }
            }
        })
        .is_ok()
}

/// The greeting and the token, then one path per line, then the end of the stream.
fn read_request(mut stream: TcpStream, first: &str) -> Option<Request> {
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut reader = BufReader::new(stream.try_clone().ok()?.take(1 << 20));
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    if line.trim_end() != first {
        return None;
    }
    let paths = reader.lines().map_while(Result::ok).filter(|l| !l.is_empty()).map(PathBuf::from).collect();
    stream.write_all(b"ok\n").ok()?;
    Some(paths)
}

/// Sends `paths` to the running app. It may have only just taken the lock, so
/// give it a moment to start listening.
fn forward(app: &AppInfo, folder: &Path, paths: &[PathBuf]) -> bool {
    let lines = paths.iter().map(|p| p.to_str().filter(|p| !p.contains(['\n', '\r'])));
    let Some(lines) = lines.collect::<Option<Vec<_>>>() else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(true) = try_forward(app, folder, &lines) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn try_forward(app: &AppInfo, folder: &Path, lines: &[&str]) -> Option<bool> {
    let running = Running::read(folder)?;
    allow_to_come_forward(running.pid);
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, running.port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(500)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    let mut message = format!("{} {}\n", greeting(app), running.token);
    for line in lines {
        message.push_str(line);
        message.push('\n');
    }
    stream.write_all(message.as_bytes()).ok()?;
    stream.shutdown(std::net::Shutdown::Write).ok()?;
    let mut reply = String::new();
    // Only the line: closing may come through as an error after it, and trying
    // again would open the files twice.
    BufReader::new(stream).read_line(&mut reply).ok()?;
    Some(reply.trim() == "ok")
}

/// Windows only lets the app the user just started bring a window to the
/// front; pass that right on to the running one, which shows the file.
fn allow_to_come_forward(pid: u32) {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn AllowSetForegroundWindow(process_id: u32) -> i32;
        }
        // SAFETY: takes a plain process id; failing only means no focus.
        unsafe { AllowSetForegroundWindow(pid) };
    }
    #[cfg(not(windows))]
    let _ = pid;
}

fn random_token() -> String {
    let state = std::collections::hash_map::RandomState::new();
    (0..2)
        .map(|i| {
            let mut h = state.build_hasher();
            h.write_u64(i);
            h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
            h.write_u32(std::process::id());
            format!("{:016x}", h.finish())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{APP, Folder};
    use super::*;

    fn launch(paths: &[&str]) -> Launch {
        Launch { paths: paths.iter().map(PathBuf::from).collect(), after_update: false }
    }

    #[test]
    fn relative_paths_become_absolute() {
        let launch = Launch::parse(["photo.jpg".into(), AFTER_UPDATE.into()].into_iter());
        assert_eq!(launch.paths, [std::env::current_dir().unwrap().join("photo.jpg")]);
        assert!(launch.after_update);
    }

    #[test]
    fn a_second_launch_hands_its_files_to_the_first() {
        let folder = Folder::new("instance-forward");
        let (tx, rx) = flume::unbounded();
        assert!(claim(&APP, Some(folder.path()), &launch(&[]), tx.clone()), "the first one runs");
        assert!(!claim(&APP, Some(folder.path()), &launch(&["/a b/ü.png", "/c.png"]), tx.clone()), "the second one leaves");
        let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(got, [PathBuf::from("/a b/ü.png"), PathBuf::from("/c.png")]);
        // With no files it asks for a new window.
        assert!(!claim(&APP, Some(folder.path()), &launch(&[]), tx));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_path_that_does_not_fit_a_line_runs_on_its_own() {
        let folder = Folder::new("instance-newline");
        let (tx, _rx) = flume::unbounded();
        assert!(claim(&APP, Some(folder.path()), &launch(&[]), tx.clone()));
        assert!(claim(&APP, Some(folder.path()), &launch(&["/a\nb.png"]), tx));
    }

    #[test]
    fn a_stranger_without_the_token_is_not_heard() {
        let folder = Folder::new("instance-token");
        let (tx, rx) = flume::unbounded();
        assert!(claim(&APP, Some(folder.path()), &launch(&[]), tx));
        let running = Running::read(&folder.path()).unwrap();
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, running.port)).unwrap();
        stream.write_all(format!("{} wrong\n/evil.png\n", greeting(&APP)).as_bytes()).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let mut reply = String::new();
        let _ = stream.read_to_string(&mut reply);
        assert_eq!(reply, "");
        assert!(rx.try_recv().is_err());
    }

    /// The version an update starts must not hand over to the one that is leaving.
    #[test]
    fn after_an_update_the_new_one_waits_for_the_old() {
        for (after_update, version) in [(true, Some("1.0.0".to_string())), (false, None)] {
            let folder = Folder::new(&format!("instance-update-{after_update}"));
            let old = File::create(folder.path().join("instance.lock")).unwrap();
            old.lock().unwrap();
            let running = Running { port: 9, token: "t".into(), pid: std::process::id(), version };
            running.write(&folder.path()).unwrap();
            let leaving = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(400));
                drop(old);
            });
            let (tx, _rx) = flume::unbounded();
            let started = Instant::now();
            assert!(claim(&APP, Some(folder.path()), &Launch { paths: vec![], after_update }, tx));
            assert!(started.elapsed() >= Duration::from_millis(300), "it waited");
            assert_eq!(Running::read(&folder.path()).unwrap().version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
            leaving.join().unwrap();
        }
    }
}
