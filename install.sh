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
# xwayland-satellite (runs X11 apps under jff) is installed with your package manager when it
# is missing. Where the distro has no package for it, the script only warns.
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
    python-gi) echo "python-gobject" ;;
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
    gtk4-layer-shell-0) echo "gtk4-layer-shell" ;;
    *) echo "$dep" ;;
    esac
    ;;
  *" debian "* | *" ubuntu "* | *" pop "* | *" linuxmint "*)
    case $dep in
    cc) echo "build-essential" ;;
    pkg-config) echo "pkg-config" ;;
    make) echo "make" ;;
    cargo) echo "cargo" ;;
    python3) echo "python3" ;;
    python-gi) echo "python3-gi gir1.2-gtk-4.0" ;;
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
    gtk4-layer-shell-0) echo "libgtk4-layer-shell-dev" ;;
    xwayland-satellite) echo "" ;;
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
    python-gi) echo "python3-gobject gtk4" ;;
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
    gtk4-layer-shell-0) echo "gtk4-layer-shell-devel" ;;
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
    python-gi) echo "python3-gobject typelib-1_0-Gtk-4_0" ;;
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
    gtk4-layer-shell-0) echo "gtk4-layer-shell-devel" ;;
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
    python-gi) echo "python3-gobject" ;;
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
    gtk4-layer-shell-0) echo "gtk4-layer-shell-devel" ;;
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
    python-gi) echo "py3-gobject3" ;;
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
    gtk4-layer-shell-0) echo "gtk4-layer-shell-dev" ;;
    xwayland-satellite) echo "" ;;
    *) echo "$dep" ;;
    esac
    ;;
  *)
    case $dep in
    xwayland-satellite) echo "" ;;
    *) echo "$dep" ;;
    esac
    ;;
  esac
}

run_pkg_manager() {
  pkgs=$1
  if [ "$(id -u)" -eq 0 ]; then
    PM_PREFIX=""
  else
    have sudo || die "missing packages ($pkgs) require root privileges, and sudo is not installed"
    if [ -t 0 ]; then
      sudo -v || die "sudo authentication failed"
    elif [ -r /dev/tty ]; then
      sudo -v </dev/tty || die "sudo authentication failed"
    else
      die "sudo requires a password, but no /dev/tty is available"
    fi
    PM_PREFIX="sudo"
  fi

  if have pacman; then
    # shellcheck disable=SC2086
    $PM_PREFIX pacman -S --needed --noconfirm $pkgs
  elif have apt-get; then
    $PM_PREFIX apt-get update
    # shellcheck disable=SC2086
    $PM_PREFIX apt-get install -y $pkgs
  elif have dnf; then
    # shellcheck disable=SC2086
    $PM_PREFIX dnf install -y $pkgs
  elif have zypper; then
    # shellcheck disable=SC2086
    $PM_PREFIX zypper install -y $pkgs
  elif have xbps-install; then
    # shellcheck disable=SC2086
    $PM_PREFIX xbps-install -Sy $pkgs
  elif have apk; then
    # shellcheck disable=SC2086
    $PM_PREFIX apk add $pkgs
  else
    die "unsupported package manager; install these packages manually: $pkgs"
  fi
}

add_missing_pkg() {
  pkg=$1
  case " $MISSING_PKGS " in
  *" $pkg "*) ;;
  *) MISSING_PKGS="${MISSING_PKGS:+$MISSING_PKGS }$pkg" ;;
  esac
}

add_missing() {
  MISSING_REASONS="$MISSING_REASONS
  - $1"
  for p in $(pkg_for_distro "$2"); do add_missing_pkg "$p"; done
}

collect_missing_deps() {
  MISSING_REASONS=""
  MISSING_PKGS=""

  for tool in git pkg-config; do
    have "$tool" || add_missing "missing command: $tool" "$tool"
  done

  if ! have xwayland-satellite && [ -n "$(pkg_for_distro xwayland-satellite)" ]; then
    add_missing "missing command: xwayland-satellite (runs X11 apps under jff)" xwayland-satellite
  fi

  if ! have cargo && [ -f "${HOME:-/nonexistent}/.cargo/env" ]; then
    . "$HOME/.cargo/env"
  fi
  if ! have cargo && ! have rustup; then
    add_missing "missing command: cargo (Rust toolchain)" cargo
  fi

  if ! have cc && ! have gcc && ! have clang; then
    add_missing "missing C compiler (cc/gcc/clang)" cc
  fi

  if [ "$DO_JFSHELL" -eq 1 ]; then
    for tool in make python3; do
      have "$tool" || add_missing "missing command: $tool" "$tool"
    done
    if have python3 && ! python3 -c 'import gi' >/dev/null 2>&1; then
      add_missing "missing python module: gi (PyGObject)" python-gi
    fi
  fi

  if [ "$DO_JFBG" -eq 1 ]; then
    have make || add_missing "missing command: make" make
  fi

  if [ "$DO_PORTAL" -eq 1 ] && ! have bash; then
    add_missing "missing command: bash" bash
  fi

  if have pkg-config; then
    REQUIRED_LIBS="libseat libinput libudev gbm egl xkbcommon wayland-server libdrm pixman-1 dbus-1"
    if [ "$DO_SETTINGS" -eq 1 ]; then
      REQUIRED_LIBS="$REQUIRED_LIBS gtk4 libadwaita-1"
    fi
    if [ "$DO_JFSHELL" -eq 1 ]; then
      REQUIRED_LIBS="$REQUIRED_LIBS gtk4 gtk4-layer-shell-0"
    fi

    for lib in $REQUIRED_LIBS; do
      pkg-config --exists "$lib" 2>/dev/null || add_missing "missing library/headers: $lib" "$lib"
    done
  fi
}

# Distros whose repos have no xwayland-satellite package get a warning instead of a failed
# install: the package manager would reject the whole batch of missing packages.
warn_xwayland_satellite() {
  have xwayland-satellite && return 0
  [ -z "$(pkg_for_distro xwayland-satellite)" ] || return 0
  warn "xwayland-satellite is not packaged for $DISTRO_ID: install it yourself (https://github.com/Supreeeme/xwayland-satellite) or X11 apps will not run under jff"
}

ensure_rust_toolchain() {
  if ! have cargo && [ -f "${HOME:-/nonexistent}/.cargo/env" ]; then
    . "$HOME/.cargo/env"
  fi
  have cargo || die "cargo is needed (install your distro's rust/cargo package or https://rustup.rs). Run as your normal user, not sudo."
  if have rustup && ! rustup show active-toolchain >/dev/null 2>&1; then
    say "configuring default rustup toolchain (stable)"
    rustup toolchain install stable --profile minimal >/dev/null 2>&1 || true
    rustup default stable || return 1
  fi
}

ensure_dependencies() {
  detect_distro
  for pass in 1 2; do
    collect_missing_deps
    [ -n "$MISSING_PKGS" ] || return 0
    if [ "$pass" -eq 2 ]; then
      die "still missing dependencies after package installation:$MISSING_REASONS
(packages: $MISSING_PKGS)"
    fi
    printf '%binstalling missing system packages on %s:%b%s\n' \
      "$C_BOLD" "$DISTRO_ID" "$C_OFF" "$MISSING_REASONS"
    run_pkg_manager "$MISSING_PKGS"
  done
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
  if needs_root "$prefix"; then
    ensure_sudo "$prefix" || return 1
    (cd "$repo" && sudo make install PREFIX="$prefix")
  else
    (cd "$repo" && make install PREFIX="$prefix")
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
  (cd "$JFF_SRC" && make install PREFIX="$PREFIX" SESSIONDIR="$PREFIX/share/wayland-sessions") ||
    return 1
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
}

install_jfshell() {
  fetch_repo jfshell || return 1
  run_make_install "$REPO_DIR" "$PREFIX" || return 1
}

# jfbg's Makefile runs the build and the wallpaper copy (~/.config/jff/fav.png) as the current
# user and puts `sudo` only in front of the copy of the binary, so it is not run through
# run_make_install, which would run all of make as root. SUDO is emptied when no root is needed.
install_jfbg() {
  fetch_repo jfbg || return 1
  say "building jfbg"
  if needs_root "$BINDIR"; then
    ensure_sudo "$BINDIR" || return 1
    jfbg_sudo=sudo
  else
    jfbg_sudo=""
  fi
  (cd "$REPO_DIR" && make install PREFIX="$PREFIX" SUDO="$jfbg_sudo") || return 1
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
  export GIT_TERMINAL_PROMPT

  if [ -f "$0" ]; then
    here=$(cd "$(dirname "$0")" && pwd)
    if [ -f "$here/Cargo.toml" ] && grep -q '^name = "jff-wm"' "$here/Cargo.toml"; then
      JFF_SRC=$here
    fi
  fi

  ensure_dependencies
  warn_xwayland_satellite
  ensure_rust_toolchain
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
  *) warn "$BINDIR is not in your PATH" ;;
  esac
  if [ -n "$FAILED" ]; then
    warn "not installed:$FAILED (the messages above say why; run again to retry, builds are cached)"
    exit 1
  fi
}

main "$@"
