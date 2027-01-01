#!/usr/bin/env bash
# Called by scripts/build-release.ps1 from Windows (through WSL): builds
# the .deb into release/ at the root of the repository.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$HOME/.cargo/env"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/reminder-target}"
out="$here/../release"
# cargo-zigbuild and zig of this machine (see build-release.ps1): with
# them the package also installs on older distributions.
zig="$HOME/.cache/reminder-zig"
if [ -d "$zig" ]; then
  export PATH="$zig/cargo/bin:$zig/zig-x86_64-linux-0.17.1:$PATH"
  "$here/../rust/packaging/linux/build-deb.sh" --glibc 2.31 --output "$out"
else
  echo "no cargo-zigbuild in $zig: the package needs the glibc of this machine" >&2
  "$here/../rust/packaging/linux/build-deb.sh" --output "$out"
fi
