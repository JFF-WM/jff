#!/bin/sh
# Install jff and the programs that go with it.
#
#   curl -fsSL https://raw.githubusercontent.com/JFF-WM/jff/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/JFF-WM/jff/main/install.sh | sh -s -- --no-portal
#
# What it installs:
#   jff                      the compositor        cargo build --release, then `make install`
#                                                  (without a Makefile: the binary to $PREFIX/bin)
#   jff-settings             the settings app      cargo build --release, binary to $PREFIX/bin
#   jfshell                  the shell             `make install PREFIX=$PREFIX`
#   jfbg                     the wallpaper         `make install PREFIX=$PREFIX`
#                                                  goes to $PREFIX/bin (sudo only for that copy), the
#                                                  default wallpaper to ~/.config/jff/fav.png
#   xdg-desktop-portal-jff   screen sharing       its install-portal.sh, always system-wide
#   a starter config         ~/.config/jff/config.kdl, written by `jff --init-config`. A config
#                            you already have is never touched.
#
# What is missing to build and run them is installed with your package manager. When a part needs
# something your distro has no package for, only that part is left out, and the script says so.
# Programs jff can do without (xwayland-satellite for X11 apps, a terminal, the clipboard tool, the
# GTK portal, FFmpeg) are installed too where the distro has them, or named in a warning.
#
# Rust: when the cargo you have is too old, a current one comes from https://rustup.rs into
# ~/.cargo, next to the one of your distro. Your PATH is not changed.
#
# Run it as your normal user. It builds as you and asks for sudo only for the copy into a
# directory you cannot write to. (Run as root it installs to /usr, but then cargo has to be on
# root's PATH, which a rustup install usually is not.)
#
# Options:
#   --no-jfshell  --no-settings  --no-jfbg  --no-portal  --no-config    leave a part out
#   --ref NAME                                  branch or tag to build in every repo
#                                               (default: the default branch of each)
#   -h, --help
#
# Environment:
#   PREFIX         where jff, jfshell, jfbg and jff-settings go. /usr as root, else ~/.local
#   PORTAL_PREFIX  where the portal goes, /usr by default: its D-Bus and systemd files only
#                  work from a system path
#   JFF_CACHE      where the repos are cloned and built, ~/.cache/jff-install by default. It is
#                  kept, so a second run only fetches and rebuilds what changed
#   JFF_GIT_BASE   where the repos come from, https://github.com/JFF-WM by default
#
# Everything is inside main(), which is called on the last line: a download cut short does not
# run half a script, and nothing the script starts can read the rest of it from the pipe.

set -eu

if [ -t 1 ]; then
  C_BOLD='\033[1m'
  C_RED='\033[31m'
  C_YELLOW='\033[33m'
  C_OFF='\033[0m'
else
  C_BOLD=''
  C_RED=''
  C_YELLOW=''
  C_OFF=''
fi

say() { printf '%b==>%b %s\n' "$C_BOLD" "$C_OFF" "$*"; }
warn() { printf '%bwarning:%b %s\n' "$C_YELLOW" "$C_OFF" "$*" >&2; }
die() {
  printf '%berror:%b %s\n' "$C_RED" "$C_OFF" "$*" >&2
  exit 1
}
have() { command -v "$1" >/dev/null 2>&1; }

step() {
  "$@" || {
    warn "failed: $*"
    return 1
  }
}

usage() {
  cat <<'EOT'
Install jff, jff-settings, jfshell, jfbg and xdg-desktop-portal-jff.

  curl -fsSL https://raw.githubusercontent.com/JFF-WM/jff/main/install.sh | sh
  curl -fsSL https://raw.githubusercontent.com/JFF-WM/jff/main/install.sh | sh -s -- --no-portal

Options:
  --no-jfshell  --no-settings  --no-jfbg  --no-portal  --no-config    leave a part out
  --ref NAME                                  branch or tag to build in every repo
  -h, --help

Environment:
  PREFIX         where jff, jfshell, jfbg and jff-settings go (/usr as root, else ~/.local)
  PORTAL_PREFIX  where the portal goes (/usr)
  JFF_CACHE      where repos are cloned and built (~/.cache/jff-install)
  JFF_GIT_BASE   where the repos come from (https://github.com/JFF-WM)
EOT
}

detect_distro() {
  DISTRO_ID="unknown"
  DISTRO_LIKE=""
  if [ -r /etc/os-release ]; then
    . /etc/os-release
    DISTRO_ID="${ID:-unknown}"
    DISTRO_LIKE="${ID_LIKE:-}"
  fi
}

pkg_for_distro() {
  dep=$1
  family="$DISTRO_ID $DISTRO_LIKE"
  case " $family " in
  *" arch "* | *" cachyos "* | *" endeavouros "* | *" manjaro "*)
    case $dep in
    cc) echo "base-devel" ;;
    pkg-config) echo "pkgconf" ;;
    make) echo "make" ;;
    cargo) echo "rust" ;;
    python3) echo "python" ;;
    python-gi) echo "python-gobject python-cairo gtk4 libadwaita gtk4-layer-shell" ;;
    bash) echo "bash" ;;
    git) echo "git" ;;
    libseat) echo "seatd" ;;
    libinput) echo "libinput" ;;
    libudev) echo "systemd-libs" ;;
    gbm | egl) echo "mesa" ;;
    xkbcommon) echo "libxkbcommon" ;;
    wayland-server) echo "wayland" ;;
    libdrm) echo "libdrm" ;;
    pixman-1) echo "pixman" ;;
    dbus-1) echo "dbus" ;;
    gtk4) echo "gtk4" ;;
    libadwaita-1) echo "libadwaita" ;;
    python-venv) echo "python" ;;
    libclang) echo "clang" ;;
    libpipewire-0.3) echo "pipewire" ;;
    ffmpeg) echo "ffmpeg" ;;
    downloader) echo "curl" ;;
    portal) echo "xdg-desktop-portal" ;;
    portal-gtk) echo "xdg-desktop-portal-gtk" ;;
    *) echo "$dep" ;;
    esac
    ;;
  *" debian "* | *" ubuntu "* | *" pop "* | *" linuxmint "*)
    case $dep in
    cc) echo "build-essential" ;;
    pkg-config) echo "pkg-config" ;;
    make) echo "make" ;;
    cargo) echo "" ;;
    python3) echo "python3" ;;
    python-gi) echo "python3-gi python3-gi-cairo python3-cairo gir1.2-gtk-4.0 gir1.2-adw-1 gir1.2-gtk4layershell-1.0" ;;
    bash) echo "bash" ;;
    git) echo "git" ;;
    libseat) echo "libseat-dev" ;;
    libinput) echo "libinput-dev" ;;
    libudev) echo "libudev-dev" ;;
    gbm) echo "libgbm-dev" ;;
    egl) echo "libegl-dev" ;;
    xkbcommon) echo "libxkbcommon-dev" ;;
    wayland-server) echo "libwayland-dev" ;;
    libdrm) echo "libdrm-dev" ;;
    pixman-1) echo "libpixman-1-dev" ;;
    dbus-1) echo "libdbus-1-dev" ;;
    gtk4) echo "libgtk-4-dev" ;;
    libadwaita-1) echo "libadwaita-1-dev" ;;
    python-venv) echo "python3-venv" ;;
    libclang) echo "clang libclang-dev" ;;
    libpipewire-0.3) echo "libpipewire-0.3-dev" ;;
    ffmpeg) echo "libavcodec-dev libavfilter-dev libavutil-dev libswscale-dev" ;;
    downloader) echo "curl" ;;
    portal) echo "xdg-desktop-portal" ;;
    portal-gtk) echo "xdg-desktop-portal-gtk" ;;
    *) echo "$dep" ;;
    esac
    ;;
  *" fedora "* | *" rhel "* | *" centos "* | *" rocky "* | *" alma "*)
    case $dep in
    cc) echo "gcc gcc-c++" ;;
    pkg-config) echo "pkgconf-pkg-config" ;;
    make) echo "make" ;;
    cargo) echo "cargo" ;;
    python3) echo "python3" ;;
    python-gi) echo "python3-gobject python3-cairo gtk4 libadwaita gtk4-layer-shell" ;;
    bash) echo "bash" ;;
    git) echo "git" ;;
    libseat) echo "libseat-devel" ;;
    libinput) echo "libinput-devel" ;;
    libudev) echo "systemd-devel" ;;
    gbm) echo "mesa-libgbm-devel" ;;
    egl) echo "mesa-libEGL-devel" ;;
    xkbcommon) echo "libxkbcommon-devel" ;;
    wayland-server) echo "wayland-devel" ;;
    libdrm) echo "libdrm-devel" ;;
    pixman-1) echo "pixman-devel" ;;
    dbus-1) echo "dbus-devel" ;;
    gtk4) echo "gtk4-devel" ;;
    libadwaita-1) echo "libadwaita-devel" ;;
    python-venv) echo "python3 python3-pip" ;;
    libclang) echo "clang clang-devel" ;;
    libpipewire-0.3) echo "pipewire-devel" ;;
    ffmpeg) echo "pkgconfig(libavcodec) pkgconfig(libavfilter) pkgconfig(libavutil) pkgconfig(libswscale)" ;;
    downloader) echo "curl" ;;
    portal) echo "xdg-desktop-portal" ;;
    portal-gtk) echo "xdg-desktop-portal-gtk" ;;
    *) echo "$dep" ;;
    esac
    ;;
  *" opensuse "* | *" suse "*)
    case $dep in
    cc) echo "gcc gcc-c++" ;;
    pkg-config) echo "pkg-config" ;;
    make) echo "make" ;;
    cargo) echo "cargo" ;;
    python3) echo "python3" ;;
    python-gi) echo "python3-gobject python3-gobject-cairo python3-gobject-Gdk python3-pycairo typelib-1_0-Gtk-4_0 typelib-1_0-Adw-1 typelib-1_0-Gtk4LayerShell-1_0" ;;
    bash) echo "bash" ;;
    git) echo "git" ;;
    libseat) echo "libseat-devel" ;;
    libinput) echo "libinput-devel" ;;
    libudev) echo "systemd-devel" ;;
    gbm) echo "Mesa-libgbm-devel" ;;
    egl) echo "Mesa-libEGL-devel" ;;
    xkbcommon) echo "libxkbcommon-devel" ;;
    wayland-server) echo "wayland-devel" ;;
    libdrm) echo "libdrm-devel" ;;
    pixman-1) echo "pixman-1-devel" ;;
    dbus-1) echo "dbus-1-devel" ;;
    gtk4) echo "gtk4-devel" ;;
    libadwaita-1) echo "libadwaita-devel" ;;
    python-venv) echo "python3 python3-pip" ;;
    libclang) echo "clang clang-devel" ;;
    libpipewire-0.3) echo "pipewire-devel" ;;
    ffmpeg) echo "pkgconfig(libavcodec) pkgconfig(libavfilter) pkgconfig(libavutil) pkgconfig(libswscale)" ;;
    downloader) echo "curl" ;;
    portal) echo "xdg-desktop-portal" ;;
    portal-gtk) echo "xdg-desktop-portal-gtk" ;;
    *) echo "$dep" ;;
    esac
    ;;
  *" void "*)
    case $dep in
    cc) echo "base-devel" ;;
    pkg-config) echo "pkg-config" ;;
    make) echo "make" ;;
    cargo) echo "cargo" ;;
    python3) echo "python3" ;;
    python-gi) echo "python3-gobject python3-cairo gtk4 libadwaita gtk4-layer-shell" ;;
    bash) echo "bash" ;;
    git) echo "git" ;;
    libseat) echo "libseat-devel" ;;
    libinput) echo "libinput-devel" ;;
    libudev) echo "eudev-libudev-devel" ;;
    gbm | egl) echo "MesaLib-devel" ;;
    xkbcommon) echo "libxkbcommon-devel" ;;
    wayland-server) echo "wayland-devel" ;;
    libdrm) echo "libdrm-devel" ;;
    pixman-1) echo "pixman-devel" ;;
    dbus-1) echo "dbus-devel" ;;
    gtk4) echo "gtk4-devel" ;;
    libadwaita-1) echo "libadwaita-devel" ;;
    python-venv) echo "python3 python3-pip" ;;
    libclang) echo "clang libclang" ;;
    libpipewire-0.3) echo "pipewire-devel" ;;
    ffmpeg) echo "ffmpeg-devel" ;;
    downloader) echo "curl" ;;
    portal) echo "xdg-desktop-portal" ;;
    portal-gtk) echo "xdg-desktop-portal-gtk" ;;
    *) echo "$dep" ;;
    esac
    ;;
  *" alpine "*)
    case $dep in
    cc) echo "build-base" ;;
    pkg-config) echo "pkgconf" ;;
    make) echo "make" ;;
    cargo) echo "cargo" ;;
    python3) echo "python3" ;;
    python-gi) echo "py3-gobject3 py3-cairo gtk4.0 libadwaita gtk4-layer-shell" ;;
    bash) echo "bash" ;;
    git) echo "git" ;;
    libseat) echo "seatd-dev" ;;
    libinput) echo "libinput-dev" ;;
    libudev) echo "eudev-dev" ;;
    gbm | egl) echo "mesa-dev" ;;
    xkbcommon) echo "libxkbcommon-dev" ;;
    wayland-server) echo "wayland-dev" ;;
    libdrm) echo "libdrm-dev" ;;
    pixman-1) echo "pixman-dev" ;;
    dbus-1) echo "dbus-dev" ;;
    gtk4) echo "gtk4.0-dev" ;;
    libadwaita-1) echo "libadwaita-dev" ;;
    python-venv) echo "python3 py3-pip" ;;
    libclang) echo "clang-dev" ;;
    libpipewire-0.3) echo "pipewire-dev" ;;
    ffmpeg) echo "ffmpeg-dev" ;;
    downloader) echo "curl" ;;
    portal) echo "xdg-desktop-portal" ;;
    portal-gtk) echo "xdg-desktop-portal-gtk" ;;
    *) echo "$dep" ;;
    esac
    ;;
  *) echo "$dep" ;;
  esac
}

become_root_for_packages() {
  PM_PREFIX=""
  [ "$(id -u)" -ne 0 ] || return 0
  have sudo || die "missing packages ($*) require root privileges, and sudo is not installed"
  if [ -t 0 ]; then
    sudo -v || die "sudo authentication failed"
  elif sudo -n true 2>/dev/null; then
    :
  elif [ -r /dev/tty ]; then
    sudo -v </dev/tty || die "sudo authentication failed"
  else
    die "sudo requires a password, but no /dev/tty is available"
  fi
  PM_PREFIX="sudo"
}

find_pkg_manager() {
  for PM in pacman apt-get dnf zypper xbps-install apk; do
    have "$PM" && return 0
  done
  PM=""
  return 1
}

# One unknown name makes a package manager refuse the whole list, so every name is tried first.
pkg_available() {
  case $PM in
  pacman) pacman -Sp "$1" ;;
  apt-get) apt-get install -s "$1" ;;
  dnf) [ -n "$($PM_PREFIX dnf -q repoquery --whatprovides "$1" 2>/dev/null)" ] ;;
  zypper) $PM_PREFIX zypper --non-interactive install --dry-run "$1" ;;
  xbps-install) xbps-query -R "$1" ;;
  apk) $PM_PREFIX apk add --simulate "$1" ;;
  esac >/dev/null 2>&1 </dev/null
}

run_pkg_manager() {
  case $PM in
  pacman) $PM_PREFIX pacman -S --needed --noconfirm "$@" ;;
  apt-get) $PM_PREFIX apt-get install -y "$@" ;;
  dnf) $PM_PREFIX dnf install -y "$@" ;;
  zypper) $PM_PREFIX zypper --non-interactive install "$@" ;;
  xbps-install) $PM_PREFIX xbps-install -y "$@" ;;
  apk) $PM_PREFIX apk add "$@" ;;
  esac
}

install_packages() {
  find_pkg_manager || {
    warn "unsupported package manager, install these yourself: $*"
    return 1
  }
  become_root_for_packages "$@"
  case $PM in
  apt-get) $PM_PREFIX apt-get update || warn "apt-get update failed" ;;
  xbps-install) $PM_PREFIX xbps-install -S || warn "xbps-install -S failed" ;;
  apk) $PM_PREFIX apk update || warn "apk update failed" ;;
  esac
  known=""
  unknown=""
  for p in "$@"; do
    if pkg_available "$p"; then known="$known $p"; else unknown="$unknown $p"; fi
  done
  [ -z "$unknown" ] || warn "no package on $DISTRO_ID for:$unknown"
  [ -n "$known" ] || return 1
  # shellcheck disable=SC2086
  run_pkg_manager $known || {
    warn "installing the packages failed"
    [ "$PM" != pacman ] || warn "a 404 above means an old package list: run \`sudo pacman -Syu\` first"
    return 1
  }
}

add_missing_pkg() {
  pkg=$1
  case " $MISSING_PKGS " in
  *" $pkg "*) ;;
  *) MISSING_PKGS="${MISSING_PKGS:+$MISSING_PKGS }$pkg" ;;
  esac
}

# need PART REASON DEP: PART (core, jff-settings, ...) cannot be built or run without DEP.
need() {
  case " $UNMET " in
  *" $1 "*) ;;
  *) UNMET="${UNMET:+$UNMET }$1" ;;
  esac
  MISSING_REASONS="$MISSING_REASONS
  - $2 ($1)"
  for p in $(pkg_for_distro "$3"); do add_missing_pkg "$p"; done
}

need_lib() {
  part=$1
  shift
  for lib in "$@"; do
    pkg-config --exists "$lib" 2>/dev/null || need "$part" "library/headers $lib" "$lib"
  done
}

# bindgen loads libclang while the portal is built.
have_libclang() {
  [ -z "${LIBCLANG_PATH:-}" ] || return 0
  for f in /usr/lib/libclang*.so* /usr/lib64/libclang*.so* /usr/lib/*/libclang*.so* \
    /usr/lib/llvm*/lib*/libclang*.so* /usr/lib64/llvm*/lib*/libclang*.so*; do
    case $f in
    *libclang-cpp*) ;;
    *) [ ! -e "$f" ] || return 0 ;;
    esac
  done
  return 1
}

# The python jfshell is started with. A pyenv or conda python3 does not see the GTK bindings of
# the distro, so the system one is tried too.
JFSHELL_IMPORTS='import sys, gi, cairo
assert sys.version_info >= (3, 12)
for name, version in ("Gtk", "4.0"), ("Adw", "1"), ("Gtk4LayerShell", "1.0"):
    gi.require_version(name, version)'
find_python() {
  for PYTHON in python3 /usr/bin/python3; do
    "$PYTHON" -c "$JFSHELL_IMPORTS" >/dev/null 2>&1 && return 0
  done
  PYTHON=python3
  return 1
}

collect_missing_deps() {
  MISSING_REASONS=""
  MISSING_PKGS=""
  UNMET=""

  for tool in git pkg-config make; do
    have "$tool" || need core "command $tool" "$tool"
  done
  if ! have cc; then need core "a C compiler (cc)" cc; fi
  load_cargo_env
  if ! have cargo && ! have rustup; then
    if [ -n "$(pkg_for_distro cargo)" ]; then
      need core "command cargo (Rust)" cargo
    elif ! have curl && ! have wget; then
      need core "curl or wget (to get Rust)" downloader
    fi
  fi
  need_lib core libseat libinput libudev gbm egl xkbcommon wayland-server libdrm pixman-1 dbus-1

  if [ "$DO_SETTINGS" -eq 1 ]; then need_lib jff-settings gtk4 libadwaita-1; fi

  if [ "$DO_JFSHELL" -eq 1 ]; then
    if ! have python3; then
      need jfshell "command python3" python3
      need jfshell "python modules for GTK 4" python-gi
      need jfshell "python module venv" python-venv
    else
      find_python || need jfshell "python 3.12 with gi, cairo, Gtk 4, Adw and Gtk4LayerShell" python-gi
      "$PYTHON" -c 'import venv, ensurepip' >/dev/null 2>&1 ||
        need jfshell "python module venv" python-venv
    fi
  fi

  if [ "$DO_PORTAL" -eq 1 ]; then
    have bash || need xdg-desktop-portal-jff "command bash" bash
    need_lib xdg-desktop-portal-jff libpipewire-0.3 xkbcommon
    have_libclang || need xdg-desktop-portal-jff "libclang" libclang
  fi
}

# want WHAT IT IS FOR, DEP: nice to have, never a reason to stop.
want() {
  OPTIONAL="$OPTIONAL
  - $1"
  for p in $(pkg_for_distro "$2"); do add_missing_pkg "$p"; done
}

collect_optional_deps() {
  OPTIONAL=""
  MISSING_PKGS=""
  have xwayland-satellite || want "xwayland-satellite: X11 apps" xwayland-satellite
  if [ -z "${JFF_TERMINAL:-}${TERMINAL:-}" ] && ! have alacritty; then
    want "alacritty: the terminal of the default keybinds (or set TERMINAL)" alacritty
  fi
  have wl-copy || want "wl-clipboard: screenshots to the clipboard" wl-clipboard
  have fc-match || want "fontconfig: fonts of the overview and messages" fontconfig
  pkg-config --exists libavcodec libavfilter libavutil libswscale 2>/dev/null ||
    want "FFmpeg headers: window-stream and phone-cast" ffmpeg
  [ -e /usr/share/dbus-1/services/org.freedesktop.portal.Desktop.service ] ||
    want "xdg-desktop-portal: screen sharing and file dialogs" portal
  [ -e /usr/share/xdg-desktop-portal/portals/gtk.portal ] ||
    want "xdg-desktop-portal-gtk: file dialogs" portal-gtk
}

load_cargo_env() {
  if ! have cargo && [ -f "${HOME:-/nonexistent}/.cargo/env" ]; then
    . "$HOME/.cargo/env"
  fi
}

# The newest Rust any of the repos asks for (the kdl crate). Raise it with them.
RUST_MIN=95

rust_is_new_enough() {
  have cargo || return 1
  minor=$(cargo --version 2>/dev/null | sed -n 's/^cargo 1\.\([0-9]*\).*/\1/p')
  [ "${minor:-0}" -ge "$RUST_MIN" ]
}

ensure_rust_toolchain() {
  load_cargo_env
  rust_is_new_enough && return 0
  if ! have rustup; then
    say "getting Rust from https://rustup.rs, 1.$RUST_MIN or newer is needed"
    tmp=$(mktemp) || return 1
    if have curl; then
      curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs -o "$tmp" || return 1
    elif have wget; then
      wget -qO "$tmp" https://sh.rustup.rs || return 1
    else
      warn "curl or wget is needed to get Rust"
      return 1
    fi
    RUSTUP_INIT_SKIP_PATH_CHECK=yes sh "$tmp" -y --profile minimal --no-modify-path </dev/null || return 1
    rm -f "$tmp"
    PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
    export PATH
  else
    say "updating Rust, 1.$RUST_MIN or newer is needed"
    rustup toolchain install stable --profile minimal || return 1
  fi
  RUSTUP_TOOLCHAIN=stable
  export RUSTUP_TOOLCHAIN
  rust_is_new_enough
}

drop_part() {
  warn "leaving $1 out, it needs what is listed above"
  FAILED="$FAILED $1"
}

ensure_dependencies() {
  detect_distro
  collect_missing_deps
  if [ -n "$UNMET" ]; then
    printf '%binstalling what is missing on %s:%b%s\n' \
      "$C_BOLD" "$DISTRO_ID" "$C_OFF" "$MISSING_REASONS"
    # shellcheck disable=SC2086
    [ -z "$MISSING_PKGS" ] || install_packages $MISSING_PKGS || true
    collect_missing_deps
    [ -z "$UNMET" ] || warn "still missing:$MISSING_REASONS"
    for part in $UNMET; do
      case $part in
      core) die "jff cannot be built without the above, install it and run this again" ;;
      jff-settings) DO_SETTINGS=0 ;;
      jfshell) DO_JFSHELL=0 ;;
      xdg-desktop-portal-jff) DO_PORTAL=0 ;;
      esac
      drop_part "$part"
    done
  fi

  collect_optional_deps
  [ -n "$OPTIONAL" ] || return 0
  say "also useful, installed where $DISTRO_ID has them:$OPTIONAL"
  # shellcheck disable=SC2086
  install_packages $MISSING_PKGS || true
  collect_optional_deps
  [ -z "$OPTIONAL" ] || warn "not installed, jff runs without:$OPTIONAL"
}

dir_needs_root() {
  [ "$(id -u)" -ne 0 ] || return 1
  d=$1
  while [ ! -e "$d" ]; do
    parent=$(dirname "$d")
    [ "$parent" != "$d" ] || break
    d=$parent
  done
  [ -w "$d" ] && return 1
  return 0
}

needs_root() {
  [ "$(id -u)" -ne 0 ] || return 1
  for p in "$@"; do
    if dir_needs_root "$p"; then
      return 0
    fi
  done
  return 1
}

ensure_sudo() {
  needs_root "$@" || return 0
  have sudo || die "root privileges are required and sudo is not installed"
  if ! sudo -n true 2>/dev/null; then
    say "elevated permissions required: enter your sudo password"
    if [ -t 0 ]; then
      sudo -v || return 1
    elif [ -r /dev/tty ]; then
      sudo -v </dev/tty || return 1
    else
      die "sudo requires a password, but no /dev/tty is available"
    fi
  fi
}

run_make_install() {
  repo=$1
  prefix=$2
  shift 2
  if needs_root "$prefix"; then
    ensure_sudo "$prefix" || return 1
    (cd "$repo" && sudo make install PREFIX="$prefix" "$@")
  else
    (cd "$repo" && make install PREFIX="$prefix" "$@")
  fi
}

run_install_file() {
  target_dir=$1
  shift
  if needs_root "$target_dir"; then
    ensure_sudo "$target_dir" || return 1
    sudo install "$@"
  else
    install "$@"
  fi
}

fetch_repo() {
  name=$1
  REPO_DIR="$CACHE/$name"
  url="$GIT_BASE/$name"
  if [ -d "$REPO_DIR/.git" ]; then
    step git -C "$REPO_DIR" fetch -q --depth 1 origin "${REF:-HEAD}" || return 1
    step git -C "$REPO_DIR" checkout -q -f FETCH_HEAD || return 1
  else
    mkdir -p "$CACHE" || return 1
    if [ -n "$REF" ]; then
      step git clone -q --depth 1 --branch "$REF" "$url" "$REPO_DIR" || return 1
    else
      step git clone -q --depth 1 "$url" "$REPO_DIR" || return 1
    fi
  fi
}

install_jff_make() {
  sessions=/usr/share/wayland-sessions
  if needs_root "$PREFIX" || ! needs_root "$sessions"; then
    run_make_install "$JFF_SRC" "$PREFIX" || return 1
    return 0
  fi
  (cd "$JFF_SRC" && make install PREFIX="$PREFIX" SESSIONDIR="$PREFIX/share/wayland-sessions" \
    PROTOCOLSDIR="$PREFIX/share/wayland-protocols") || return 1
  if [ -f "$JFF_SRC/resources/jff.desktop.in" ]; then
    ensure_sudo "$sessions" || return 1
    tmp=$(mktemp) || return 1
    sed "s|@PREFIX@|$PREFIX|g" "$JFF_SRC/resources/jff.desktop.in" >"$tmp" || return 1
    sudo install -Dm644 "$tmp" "$sessions/jff.desktop" || return 1
    rm -f "$tmp"
  fi
}

install_jff() {
  if [ -z "$JFF_SRC" ]; then
    fetch_repo jff || return 1
    JFF_SRC=$REPO_DIR
  fi
  say "building jff (a few minutes the first time)"
  (cd "$JFF_SRC" && cargo build --release) || return 1
  if [ -f "$JFF_SRC/Makefile" ]; then
    install_jff_make || return 1
  else
    step run_install_file "$BINDIR" -Dm755 "$JFF_SRC/target/release/jff" "$BINDIR/jff" || return 1
    step run_install_file "$BINDIR" -Dm755 "$JFF_SRC/target/release/jff-keep" "$BINDIR/jff-keep" || return 1
    if [ -f "$JFF_SRC/config.example" ]; then
      step run_install_file "$PREFIX/share/jff" -Dm644 "$JFF_SRC/config.example" "$PREFIX/share/jff/config.example" ||
        return 1
    fi
  fi
}

install_settings() {
  fetch_repo jff-settings || return 1
  say "building jff-settings"
  (cd "$REPO_DIR" && cargo build --release) || return 1
  step run_install_file "$BINDIR" -Dm755 "$REPO_DIR/target/release/jff-settings" "$BINDIR/jff-settings" ||
    return 1
  tmp=$(mktemp) || return 1
  cat >"$tmp" <<EOT
[Desktop Entry]
Type=Application
Name=jff Settings
Comment=Edit the jff compositor configuration
Exec=$BINDIR/jff-settings
Icon=preferences-system
Terminal=false
Categories=Settings;DesktopSettings;GTK;
Keywords=jff;compositor;wayland;config;
EOT
  apps="$PREFIX/share/applications"
  step run_install_file "$apps" -Dm644 "$tmp" "$apps/dev.jff.Settings.desktop" || return 1
  rm -f "$tmp"
}

install_jfshell() {
  fetch_repo jfshell || return 1
  run_make_install "$REPO_DIR" "$PREFIX" PYTHON="$PYTHON" || return 1
}

# jfbg's Makefile runs the build and the wallpaper copy (~/.config/jff/fav.png) as the current
# user and puts `sudo` only in front of the copy of the binary, so it is not run through
# run_make_install, which would run all of make as root. SUDO is emptied when no root is needed.
# A fav.png that is already there may be your own picture, so the default one then stays in the cache.
install_jfbg() {
  fetch_repo jfbg || return 1
  say "building jfbg"
  if needs_root "$BINDIR"; then
    ensure_sudo "$BINDIR" || return 1
    jfbg_sudo=sudo
  else
    jfbg_sudo=""
  fi
  wallpaper_dir="$HOME/.config/jff"
  [ ! -e "$wallpaper_dir/fav.png" ] || wallpaper_dir="$CACHE/default-wallpaper"
  (cd "$REPO_DIR" && make install PREFIX="$PREFIX" SUDO="$jfbg_sudo" CONFIGDIR="$wallpaper_dir") ||
    return 1
}

install_portal() {
  fetch_repo xdg-desktop-portal-jff || return 1
  script=install-portal.sh
  [ -f "$REPO_DIR/$script" ] || script=install.sh
  [ -f "$REPO_DIR/$script" ] || {
    warn "no install-portal.sh in xdg-desktop-portal-jff"
    return 1
  }
  say "building and installing the portal into $PORTAL_PREFIX (it asks for sudo itself)"
  (cd "$REPO_DIR" && PREFIX="$PORTAL_PREFIX" bash "./$script") || return 1
}

install_config() {
  jff_bin="$BINDIR/jff"
  [ -x "$jff_bin" ] || jff_bin=$(command -v jff) || {
    warn "jff is not where it was installed, run \`jff --init-config\` yourself"
    return 1
  }
  "$jff_bin" --init-config || return 1
}

component() {
  say "$1"
  if "$2"; then
    DONE="$DONE $1"
  else
    FAILED="$FAILED $1"
    warn "$1 was not installed"
  fi
}

main() {
  DO_JFSHELL=1
  DO_SETTINGS=1
  DO_JFBG=1
  DO_PORTAL=1
  DO_CONFIG=1
  REF=""
  while [ $# -gt 0 ]; do
    case $1 in
    --no-jfshell) DO_JFSHELL=0 ;;
    --no-settings) DO_SETTINGS=0 ;;
    --no-jfbg) DO_JFBG=0 ;;
    --no-portal) DO_PORTAL=0 ;;
    --no-config) DO_CONFIG=0 ;;
    --ref)
      [ $# -ge 2 ] || die "--ref needs a branch or tag"
      REF=$2
      shift
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    *) die "unknown option: $1 (try --help)" ;;
    esac
    shift
  done

  if [ -z "${PREFIX:-}" ]; then
    if [ "$(id -u)" -eq 0 ]; then
      PREFIX=/usr
    else
      PREFIX="${HOME:?HOME is not set}/.local"
    fi
  fi
  BINDIR="$PREFIX/bin"
  PORTAL_PREFIX="${PORTAL_PREFIX:-/usr}"
  CACHE="${JFF_CACHE:-${XDG_CACHE_HOME:-${HOME:?HOME is not set}/.cache}/jff-install}"
  GIT_BASE="${JFF_GIT_BASE:-https://github.com/JFF-WM}"
  DONE=""
  FAILED=""
  JFF_SRC=""

  GIT_TERMINAL_PROMPT=0
  # Each repo installs from its own target/, whatever your cargo config says.
  CARGO_TARGET_DIR=target
  export GIT_TERMINAL_PROMPT CARGO_TARGET_DIR

  if [ -f "$0" ]; then
    here=$(cd "$(dirname "$0")" && pwd)
    if [ -f "$here/Cargo.toml" ] && grep -q '^name = "jff-wm"' "$here/Cargo.toml"; then
      JFF_SRC=$here
    fi
  fi

  ensure_dependencies
  ensure_rust_toolchain || die "Rust 1.$RUST_MIN or newer is needed, see https://rustup.rs"
  ensure_sudo "$PREFIX" || die "sudo did not work"

  say "installing to $PREFIX (repos and builds in $CACHE)"
  component jff install_jff
  if [ "$DO_SETTINGS" -eq 1 ]; then component jff-settings install_settings; fi
  if [ "$DO_JFSHELL" -eq 1 ]; then component jfshell install_jfshell; fi
  if [ "$DO_JFBG" -eq 1 ]; then
    if [ "$(id -u)" -eq 0 ]; then
      warn "running as root: jfbg's default wallpaper goes into root's ~/.config/jff, not your own"
    fi
    component jfbg install_jfbg
  fi
  if [ "$DO_PORTAL" -eq 1 ]; then component xdg-desktop-portal-jff install_portal; fi

  if [ "$DO_CONFIG" -eq 1 ]; then
    if [ "$(id -u)" -eq 0 ]; then
      warn "running as root: no config written into root's home. As your own user, run: jff --init-config"
    else
      case " $DONE " in
      *" jff "*) component config install_config ;;
      *) warn "jff was not installed, so no config was written" ;;
      esac
    fi
  fi

  printf '\n'
  [ -z "$DONE" ] || say "installed:$DONE"
  case ":$PATH:" in
  *":$BINDIR:"*) ;;
  *) warn "$BINDIR is not in your PATH, so your shell does not find jff (a jff session does)" ;;
  esac
  other=$(command -v jff || true)
  if [ -n "$other" ] && [ "$other" != "$BINDIR/jff" ]; then
    warn "$other is another jff and comes first in your PATH"
  fi
  # logind and elogind both make this directory.
  if [ ! -d /run/systemd/seats ] && [ ! -S /run/seatd.sock ]; then
    warn "no logind or seatd is running, jff needs one of them to start from a login manager or TTY"
  fi
  if [ -n "$FAILED" ]; then
    warn "not installed:$FAILED (the messages above say why; run again to retry, builds are cached)"
    exit 1
  fi
  if [ -n "${JFF_SOCKET:-}" ]; then
    say "\`jff msg restart\` starts the new jff in this session"
  else
    say "log out and pick jff in your login manager, or run $BINDIR/jff-session from a TTY"
  fi
}

main "$@"
