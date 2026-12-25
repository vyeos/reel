# Releasing

How Reel is built, packaged and published, written so another desktop app
can copy the same setup. In the examples, replace `reel`/`Reel` with the
app's name and `vyeos/reel` with its repository.

## The idea

- **One tag, one release.** Pushing a tag like `v0.2.0` builds every
  platform in CI, tests each installer, and publishes a GitHub release.
  Nothing is built or uploaded by hand.
- **Fixed file names.** Each release has the same asset names, so
  `releases/latest/download/<name>` always points at the newest build. The
  README, the install scripts and the workflow all use these names.
- **No admin rights.** Every installer works for the current user, and
  every one can uninstall cleanly.
- **Tested before it ships.** Each job installs what it just built on the
  runner, checks the result, uninstalls it, and checks that nothing is left.
- **Self-contained.** The binary carries its icons, fonts and app icon. The
  only outside dependency is what the system provides (on Linux, the
  packages the `.deb`/`.rpm` declare).

## Release files

| File | Platform | What it is |
| --- | --- | --- |
| `<app>-windows-x64-setup.exe` | Windows | Inno Setup installer: Start menu, Open with, `PATH`, Settings > Apps entry |
| `<app>-windows-x64.zip` | Windows | Portable: unzip and run |
| `<app>-linux-x64.deb` | Debian, Ubuntu | nfpm package installing to `/usr` |
| `<app>-linux-x64.rpm` | Fedora, openSUSE | Same contents as the `.deb` |
| `<app>-linux-x64.tar.gz` | Any Linux | Binary, `.desktop` file and icon, used by `install.sh` |
| `<app>-macos.dmg` | macOS | Universal `.app` (Apple Silicon and Intel), ad-hoc signed |

Keep this table, the header comment in `release.yml`, the install scripts
and the README's download links in step whenever a name changes.

## Repository layout

```
.github/workflows/ci.yml        build and test on all three systems, every push and PR
.github/workflows/release.yml   build, package and test; publish on a version tag
installer/windows/<app>.iss     Inno Setup script
installer/linux/nfpm.yaml       .deb and .rpm definition
assets/linux/<app>.desktop      Linux launcher entry, with MimeType= for Open With
assets/brand/logo.svg           source of every icon
assets/brand/logo-small.svg     simplified mark for 16–32 px
assets/brand/icon-512.png       PNG for macOS and Linux
build.rs                        renders the SVGs into icon-512.png and a multi-size .ico
scripts/install.ps1             Windows one-liner install, update and uninstall
scripts/install.sh              Linux and macOS one-liner install, update and uninstall
scripts/macos-bundle.sh         builds the .app from a binary
```

## Versioning

- The version lives in one place: `version` in `Cargo.toml`. The workflow
  reads it from there for the installers.
- Tags are `v` plus that version: `v0.2.0`.
- Builds use `--locked`, so commit `Cargo.lock`.

## Cutting a release

1. Bump `version` in `Cargo.toml` and run `cargo build` so `Cargo.lock`
   follows.
2. Commit, push to `main`, and wait for CI and the Release workflow to pass on
   all three systems. That Release run publishes nothing. It keeps the
   installers under **Artifacts** on its page, to try before the release.
3. Tag and push the tag:

   ```sh
   git tag v0.2.0
   git push origin v0.2.0
   ```

4. The Release workflow publishes the installers from step 2, with notes
   generated from the commits since the last tag. If there are none for the
   tagged commit (it isn't the one that was built, that run isn't done, or its
   files have expired), it first builds and tests them itself.

To try the packaging without publishing, run the Release workflow by hand
from the Actions tab (`workflow_dispatch`). It builds and tests everything
and keeps the files as workflow artifacts. The publish job only runs for
tags.

## What each job does

**Windows** (`windows-latest`)
- `cargo build --release --locked`.
- Portable zip of the exe and `JetBrainsMono-LICENSE`.
- Downloads a pinned Inno Setup version, compiles the `.iss` with the
  version, the exe folder and the `.ico` that `build.rs` made.
- Installs with `scripts/install.ps1 -Installer <file>`, checks the exe, the
  Start menu shortcut, the Open with registry entry and `PATH`, launches the
  app (only warns if it exits, since runners may have no GPU), uninstalls and
  checks that all of it is gone.

**Linux** (`ubuntu-22.04`, for an older glibc, so the binary runs on more
distributions)
- Installs build dependencies. Remove `libunwind-14-dev` first: the runner
  image ships it and it conflicts with GStreamer's.
- Builds, then packages `.deb` and `.rpm` with a pinned nfpm, and a
  `.tar.gz`.
- Installs the `.deb` with apt, checks the binary, the desktop entry, that
  `ldd` finds every library and that the runtime pieces the app needs are
  there. Removes it and checks.
- Runs `install.sh --archive` on the tarball, checks, uninstalls.

**macOS** (`macos-latest`)
- Builds for `aarch64-apple-darwin` and `x86_64-apple-darwin`, joins them
  with `lipo`.
- `scripts/macos-bundle.sh` makes the `.app` (Info.plist, `.icns` from
  `icon-512.png`, ad-hoc `codesign`), then `hdiutil` makes the `.dmg` with
  an Applications link.
- Runs `install.sh --archive` on the `.dmg`, checks, uninstalls.

**Find** (`ubuntu-latest`)
- For a tag, looks for a Release run on `main` that passed for the same commit
  and still has its files. With one, the three jobs above are skipped.

**Release** (`ubuntu-latest`, tags only)
- Downloads the artifacts of that run, or of this one, and runs
  `gh release create <tag> dist/* --generate-notes`.

## Installers

**Windows (Inno Setup).**
- Per-user by default (`PrivilegesRequired=lowest`) into
  `%LOCALAPPDATA%\Programs\<App>`, with an all-users option in the dialog.
- Generate the `AppId` GUID once and **never change it**: Windows uses it to
  find the installed app and upgrade it in place.
- Registers the app under Open with and Default apps for its file types,
  adds the install folder to the user's `PATH`, and an uninstall entry.
- `CloseApplications=yes` so an update can replace a running exe.

**Linux (nfpm).** Installs to `/usr/bin`, `/usr/share/applications`, and
`/usr/share/icons/hicolor` (SVG plus 512 px PNG). Declare runtime libraries
under `depends` and optional extras under `recommends`, separately for deb
and rpm (the package names differ).

**macOS.** Not notarized (that needs a paid developer account), so it's
ad-hoc signed and the README tells users to click Open Anyway in Privacy &
Security once. The install script avoids this, because files it copies
aren't quarantined.

## Install scripts

Both are meant to be piped from the `main` branch, and running one again
updates the app:

```powershell
irm https://raw.githubusercontent.com/<owner>/<app>/main/scripts/install.ps1 | iex
```

```sh
curl -fsSL https://raw.githubusercontent.com/<owner>/<app>/main/scripts/install.sh | sh
```

- Download the fixed-name asset from `releases/latest/download/`.
- Windows: run the setup silently for the current user
  (`/VERYSILENT /CURRENTUSER /CLOSEAPPLICATIONS`). `-Uninstall` finds the
  uninstall entry by `AppId` and waits for it to finish.
- Linux: binary to `~/.local/bin`, `.desktop` and icon to `~/.local/share`,
  and say which system packages to install if something is missing.
- macOS: `.app` to `~/Applications`, register it with Launch Services,
  symlink it into `~/.local/bin`.
- Make sure `~/.local/bin` is on `PATH`. Never use `sudo` or admin rights.
- Accept `--archive FILE` / `-Installer FILE` so CI can test the files it
  just built.
- Exit with a clear message on unsupported CPUs or systems.

## Updates

The apps update themselves from these releases (`src/family/update.rs`):

1. A few seconds after starting, then every six hours, the app asks where
   `github.com/<repo>/releases/latest` redirects and reads the version from
   the tag. The request goes through the system's `curl`, so the apps carry
   no TLS library.
2. If the release is newer, the app downloads the file matching how it was
   installed (the setup exe, the Windows zip, the dmg or the Linux
   tar.gz) and checks it against the release's `SHA256SUMS`, which the
   release job writes. A release without that file can't be installed by
   the app. The download is in a folder only this user can get into.
3. The title bar then shows **Update to x.y.z**. Clicking it checks the
   download once more and asks every window whether the app may leave
   (unsaved edits, an export still running). Then it hands over: on Windows,
   the setup exe runs silently with `/RELAUNCH=1` (the installer's `[Run]`
   section starts the app again); the zip, the `.app` bundle and
   install.sh's copy are swapped in place, all or nothing, and restarted.

The checksums come from the same release as the files. They catch a broken
or changed download, not a release someone else published: that takes a
signature, made with a key only the owner has.

Copies a package manager installed (.deb, .rpm) and development builds only
announce a release, with a link to its page. Settings has a switch to turn
the checks off for all three apps.

## App icon

`build.rs` renders `assets/brand/logo.svg` with `resvg` at build time:

- `icon-512.png` in `OUT_DIR` for the Linux window icon and the macOS Dock
  icon.
- On Windows, a multi-size `.ico` (16–256 px) embedded as resource 1. Sizes
  up to 32 px use `logo-small.svg`, a simplified mark that stays legible.
  The installer reuses the same `.ico`.

## CI

`ci.yml` runs on every push to `main` and every pull request:
`cargo build --locked` and `cargo test --locked --bins` on Windows, Ubuntu
22.04 and macOS, with `fail-fast: false` so one broken platform doesn't hide
the others.

## Things that bit us

- A dependency can break on a new `libc` or runner image. Patch it under
  `patches/` with `[patch.crates-io]`, and explain the patch and when to
  remove it in `patches/README.md`.
- Mark binary files in `.gitattributes` (`*.png`, `*.ico`, `*.ttf binary`)
  and shell and YAML files as `eol=lf`, or Windows checkouts break the
  scripts.
- Release builds on Windows set `windows_subsystem = "windows"` so no console
  window opens. That also hides `eprintln!`, so debug with a dev build.
