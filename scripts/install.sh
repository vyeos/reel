#!/bin/sh
# Installs (or updates) Ember for the current user on Linux or macOS, from the
# latest GitHub release.
#
#   curl -fsSL https://raw.githubusercontent.com/vyeos/ember/main/scripts/install.sh | sh
#
# To uninstall:
#
#   curl -fsSL https://raw.githubusercontent.com/vyeos/ember/main/scripts/install.sh | sh -s -- --uninstall
#
# Linux: puts Ember in ~/.local/bin and adds a launcher entry with the Ember
# icon (which also adds Ember to "Open With" for video and audio). Playback
# uses the system's GStreamer; the script says what to install if it's missing.
# macOS: puts Ember.app in ~/Applications, registers it for "Open With" and
# links it into ~/.local/bin.
# Both make sure ~/.local/bin is on your PATH. Nothing here needs sudo.
#
# Pass --archive FILE to install from a downloaded release archive
# (ember-linux-x64.tar.gz or ember-macos.dmg).

set -eu

repo="vyeos/ember"
bin="$HOME/.local/bin/ember"

archive=""
uninstall=0
while [ $# -gt 0 ]; do
  case "$1" in
    --uninstall) uninstall=1 ;;
    --archive) archive="$2"; shift ;;
    *) echo "Unknown option: $1" >&2; exit 1 ;;
  esac
  shift
done

case "$(uname -s)" in
  Linux)
    case "$(uname -m)" in
      x86_64 | amd64) ;;
      *) echo "Ember's Linux download is for x86-64 only. On this machine, build it from source (see the README)." >&2; exit 1 ;;
    esac
    os=linux
    asset=ember-linux-x64.tar.gz
    data="${XDG_DATA_HOME:-$HOME/.local/share}"
    desktop="$data/applications/ember.desktop"
    icon="$data/icons/hicolor/scalable/apps/ember.svg"
    profile="$HOME/.profile"
    ;;
  Darwin)
    os=macos
    asset=ember-macos.dmg
    app="$HOME/Applications/Ember.app"
    lsregister=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
    profile="$HOME/.zprofile"
    ;;
  *)
    echo "This script installs Ember on Linux and macOS. On Windows, use install.ps1 (see the README)." >&2
    exit 1
    ;;
esac

if [ "$uninstall" = 1 ]; then
  rm -f "$bin"
  if [ "$os" = linux ]; then
    rm -f "$desktop" "$icon"
    update-desktop-database "$data/applications" 2>/dev/null || true
  else
    pkill -x ember 2>/dev/null || true
    [ -d "$app" ] && "$lsregister" -u "$app" 2>/dev/null || true
    rm -rf "$app"
  fi
  echo "Ember is uninstalled."
  exit 0
fi

temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT

if [ -z "$archive" ]; then
  archive="$temp/$asset"
  echo "Downloading Ember..."
  curl -fsSL -o "$archive" "https://github.com/$repo/releases/latest/download/$asset"
fi

mkdir -p "$(dirname "$bin")"
if [ "$os" = linux ]; then
  tar -xzf "$archive" -C "$temp"
  src="$temp/ember"
  install -Dm755 "$src/ember" "$bin"
  install -Dm644 "$src/ember.svg" "$icon"
  mkdir -p "$(dirname "$desktop")"
  sed "s|^Exec=ember|Exec=$bin|" "$src/ember.desktop" > "$desktop"
  update-desktop-database "$data/applications" 2>/dev/null || true
  where="your app menu"
  default="xdg-mime default ember.desktop video/mp4"
else
  hdiutil attach "$archive" -nobrowse -readonly -quiet -mountpoint "$temp/dmg"
  pkill -x ember 2>/dev/null || true
  mkdir -p "$(dirname "$app")"
  rm -rf "$app"
  ditto "$temp/dmg/Ember.app" "$app"
  hdiutil detach "$temp/dmg" -quiet
  # A browser download carries a quarantine flag that makes Gatekeeper refuse
  # the unsigned app; curl doesn't set it, but --archive may be such a file.
  xattr -dr com.apple.quarantine "$app" 2>/dev/null || true
  "$lsregister" -f "$app"
  ln -sf "$app/Contents/MacOS/ember" "$bin"
  where="Spotlight, Launchpad or ~/Applications"
  default="select a video in Finder, press Cmd+I, choose Ember under Open with, click Change All"
fi

echo
echo "Ember is installed. Open it from $where, or run 'ember' in a terminal."
case ":$PATH:" in
  *":$HOME/.local/bin:"*) ;;
  *)
    grep -qs 'HOME/.local/bin' "$profile" || echo 'export PATH="$HOME/.local/bin:$PATH"' >> "$profile"
    echo "Added ~/.local/bin to your PATH in $profile; open a new terminal (on Linux, log out and back in) for 'ember' to work there."
    ;;
esac
echo "To make it the default player: $default"

if [ "$os" = linux ] && ! command -v gst-inspect-1.0 >/dev/null 2>&1; then
  echo
  echo "Ember plays video through GStreamer, which doesn't look installed. On Debian/Ubuntu:"
  echo "  sudo apt install gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-libav"
  echo "On Fedora:"
  echo "  sudo dnf install gstreamer1-plugins-base gstreamer1-plugins-good gstreamer1-plugin-libav"
fi
