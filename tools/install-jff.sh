#!/bin/sh
# Build and install jff.
#   tools/install-jff.sh          release profile (fast build)
#   tools/install-jff.sh --lean   lean profile (slow build, lowest CPU/RAM use)
set -eu

cd "$(dirname "$0")/.."

profile=release
for arg in "$@"; do
  case "$arg" in
  --lean) profile=lean ;;
  -h | --help)
    echo "usage: $0 [--lean]"
    exit 0
    ;;
  *)
    echo "unknown option: $arg" >&2
    echo "usage: $0 [--lean]" >&2
    exit 1
    ;;
  esac
done

# `make install` must know which target dir to copy from: release builds to
# target/release, the lean profile to target/lean.
if ! grep -q 'PROFILE' Makefile; then
  echo "Makefile does not read PROFILE, so it would install target/release/jff." >&2
  echo "Change its binary path to target/\$(PROFILE)/jff with PROFILE ?= release" >&2
  exit 1
fi

echo "==> building with profile: $profile"
cargo build --profile "$profile"

echo "==> installing"
sudo make install PROFILE="$profile"

echo "==> done, \`jff msg restart\` starts the new one in this session"
