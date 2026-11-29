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
#   xdg-desktop-portal-jff   screen sharing       its install-portal.sh, always system-wide
#   a starter config         ~/.config/jff/config.kdl, written by `jff --init-config`. A config
#                            you already have is never touched.
#
# Run it as your normal user. It builds as you and asks for sudo only for the copy into a
# directory you cannot write to. (Run as root it installs to /usr, but then cargo has to be on
# root's PATH, which a rustup install usually is not.)
#
# Options:
#   --no-jfshell  --no-settings  --no-portal  --no-config    leave a part out
#   --ref NAME                                  branch or tag to build in every repo
#                                               (default: the default branch of each)
#   -h, --help
#
# Environment:
#   PREFIX         where jff, jfshell and jff-settings go. /usr as root, else ~/.local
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
Install jff, jff-settings, jfshell and xdg-desktop-portal-jff.

  curl -fsSL https://raw.githubusercontent.com/JFF-WM/jff/main/install.sh | sh
  curl -fsSL https://raw.githubusercontent.com/JFF-WM/jff/main/install.sh | sh -s -- --no-portal

Options:
  --no-jfshell  --no-settings  --no-portal  --no-config    leave a part out
  --ref NAME                                  branch or tag to build in every repo
  -h, --help

Environment:
  PREFIX         where jff, jfshell and jff-settings go (/usr as root, else ~/.local)
  PORTAL_PREFIX  where the portal goes (/usr)
  JFF_CACHE      where repos are cloned and built (~/.cache/jff-install)
  JFF_GIT_BASE   where the repos come from (https://github.com/JFF-WM)
EOT
}

need_sudo() {
  [ "$(id -u)" -ne 0 ] || return 1
  dir=$1
  while [ ! -e "$dir" ]; do
    dir=$(dirname "$dir")
  done
  [ -w "$dir" ] && return 1
  return 0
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

refresh_sudo() {
  [ -n "$SUDO" ] || return 0
  sudo -v || return 1
}

install_jff() {
  if [ -z "$JFF_SRC" ]; then
    fetch_repo jff || return 1
    JFF_SRC=$REPO_DIR
  fi
  say "building jff (a few minutes the first time)"
  (cd "$JFF_SRC" && cargo build --release) || return 1
  refresh_sudo || return 1
  if [ -f "$JFF_SRC/Makefile" ]; then
    (cd "$JFF_SRC" && $SUDO make install PREFIX="$PREFIX") || return 1
  else
    step $SUDO install -Dm755 "$JFF_SRC/target/release/jff" "$BINDIR/jff" || return 1
    if [ -f "$JFF_SRC/config.example" ]; then
      step $SUDO install -Dm644 "$JFF_SRC/config.example" "$PREFIX/share/jff/config.example" ||
        return 1
    fi
  fi
}

install_settings() {
  fetch_repo jff-settings || return 1
  say "building jff-settings"
  (cd "$REPO_DIR" && cargo build --release) || return 1
  refresh_sudo || return 1
  step $SUDO install -Dm755 "$REPO_DIR/target/release/jff-settings" "$BINDIR/jff-settings" ||
    return 1
}

install_jfshell() {
  fetch_repo jfshell || return 1
  refresh_sudo || return 1
  (cd "$REPO_DIR" && $SUDO make install PREFIX="$PREFIX") || return 1
}

install_portal() {
  fetch_repo xdg-desktop-portal-jff || return 1
  script=install-portal.sh
  [ -f "$REPO_DIR/$script" ] || script=install.sh
  [ -f "$REPO_DIR/$script" ] || {
    warn "no install-portal.sh in xdg-desktop-portal-jff"
    return 1
  }
  say "building and installing the portal (it asks for sudo itself)"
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
  DO_PORTAL=1
  DO_CONFIG=1
  REF=""
  while [ $# -gt 0 ]; do
    case $1 in
    --no-jfshell) DO_JFSHELL=0 ;;
    --no-settings) DO_SETTINGS=0 ;;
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

  have git || die "git is needed"
  if ! have cargo && [ -f "${HOME:-/nonexistent}/.cargo/env" ]; then
    . "$HOME/.cargo/env"
  fi
  have cargo || die "cargo is needed (https://rustup.rs). If you ran this with sudo, run it as your own user: it asks for sudo when it has to"
  if [ "$DO_JFSHELL" -eq 1 ]; then
    have make || die "make is needed for jfshell (or pass --no-jfshell)"
    have python3 || die "python3 is needed for jfshell (or pass --no-jfshell)"
  fi
  if [ "$DO_PORTAL" -eq 1 ] && ! have bash; then
    die "bash is needed for the portal installer (or pass --no-portal)"
  fi
  if have pkg-config; then
    for lib in libseat libinput libudev gbm egl xkbcommon; do
      pkg-config --exists "$lib" ||
        warn "$lib not found by pkg-config: building jff will probably fail (needs libseat, libinput, udev, gbm, EGL, xkbcommon development files)"
    done
  fi

  SUDO=""
  if need_sudo "$BINDIR"; then
    have sudo || die "$BINDIR is not writable and there is no sudo: run as root, or set PREFIX to a directory you own"
    SUDO=sudo
    say "$PREFIX is a system path: sudo will ask for your password"
    sudo -v || die "sudo did not work"
  fi

  say "installing to $PREFIX (repos and builds in $CACHE)"
  component jff install_jff
  if [ "$DO_SETTINGS" -eq 1 ]; then component jff-settings install_settings; fi
  if [ "$DO_JFSHELL" -eq 1 ]; then component jfshell install_jfshell; fi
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
