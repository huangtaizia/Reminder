#!/usr/bin/env bash
# Builds the .deb package from a release build: the binary, the menu entry,
# the hicolor icons, the licence files and the Debian control files. Needs
# cargo, dpkg-deb, fakeroot, binutils (objdump, readelf) and python3.
#
#   packaging/linux/build-deb.sh [options]
#
#     --no-build         package the release binary that is already there
#     --binary PATH      package this binary instead of building one
#     --glibc VERSION    link against an older glibc with cargo-zigbuild and
#                        zig (both in $PATH), so that the package also
#                        installs on older distributions (Debian 11 and
#                        Ubuntu 20.04 have glibc 2.31)
#     --target TRIPLE    target triple for --glibc (default
#                        x86_64-unknown-linux-gnu)
#     --revision N      package revision (default 1)
#     --output DIR       where to put the .deb (default <target dir>/dist)
#
# The package depends on the glibc the binary was linked against (read from
# its symbol versions). A normal build needs the glibc of the machine it was
# built on; --glibc lowers that. DEB_MAINTAINER overrides the Maintainer
# field (default: the author of the last commit).
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
deb="$here/deb"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
build=yes; bin=""; glibc=""; triple="x86_64-unknown-linux-gnu"; revision=1
out="$target_dir/dist"
while [ $# -gt 0 ]; do
  case "$1" in
    --no-build) build=no ;;
    --binary) build=no; bin="${2:?--binary needs a path}"; shift ;;
    --glibc) glibc="${2:?--glibc needs a version}"; shift ;;
    --target) triple="${2:?--target needs a triple}"; shift ;;
    --revision) revision="${2:?--revision needs a number}"; shift ;;
    --output) out="${2:?--output needs a directory}"; shift ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done
for tool in cargo dpkg-deb fakeroot objdump readelf python3; do
  command -v "$tool" >/dev/null 2>&1 || { echo "$tool not found in \$PATH" >&2; exit 1; }
done

cd "$root"
if [ "$build" = yes ]; then
  if [ -n "$glibc" ]; then
    for tool in cargo-zigbuild zig; do
      command -v "$tool" >/dev/null 2>&1 || { echo "$tool not found in \$PATH; it is needed for --glibc" >&2; exit 1; }
    done
    cargo zigbuild --release --target "$triple.$glibc"
    bin="$target_dir/$triple/release/reminder"
  else
    cargo build --release
    bin="$target_dir/release/reminder"
  fi
elif [ -z "$bin" ]; then
  if [ -n "$glibc" ]; then bin="$target_dir/$triple/release/reminder"; else bin="$target_dir/release/reminder"; fi
fi
[ -x "$bin" ] || { echo "binary not found or not executable: $bin" >&2; exit 1; }

case "${triple%%-*}" in
  x86_64) arch=amd64; machine="Advanced Micro Devices X86-64" ;;
  aarch64) arch=arm64; machine="AArch64" ;;
  *) echo "unsupported target: $triple" >&2; exit 2 ;;
esac
readelf -h "$bin" | grep -q "^ *Machine: *$machine\$" \
  || { echo "$bin was not built for $triple" >&2; exit 1; }

# Package data from the Cargo manifest.
eval "$(cargo metadata --format-version 1 --no-deps | python3 -c '
import json, shlex, sys
p = json.load(sys.stdin)["packages"][0]
print("version=%s" % shlex.quote(p["version"]))
print("description=%s" % shlex.quote(p.get("description", "").replace("\n", " ")))
print("authors=%s" % shlex.quote(", ".join(p.get("authors") or [])))')"
maintainer="${DEB_MAINTAINER:-$(git log -1 --format='%an <%ae>' 2>/dev/null || true)}"
[ -n "$maintainer" ] || maintainer="$authors"

# The glibc floor is read from the binary itself, so it is right for any
# toolchain. The other packages hold the libraries the app loads at run
# time without linking to them: libxcb (X11), libwayland-* and libxkbcommon
# (Wayland), libxkbcommon-x11, libxcursor, libxi and libx11 (X11),
# libfontconfig (system fonts), libegl and libvulkan (wgpu).
glibc_min="$(objdump -T "$bin" | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sort -uV | tail -n 1)"
depends="libc6"
[ -n "$glibc_min" ] && depends="libc6 (>= ${glibc_min#GLIBC_})"
depends="$depends, libegl1, libfontconfig1, libvulkan1, libwayland-client0, libwayland-cursor0,"
depends="$depends libwayland-egl1, libx11-6, libxcb1, libxcursor1, libxi6, libxkbcommon-x11-0"

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
chmod 755 "$stage"
install -Dm755 "$bin" "$stage/usr/bin/reminder"
# Text files from the working tree may have CRLF line endings (a checkout
# with core.autocrlf); the package files must not.
for src in "$here/com.hhv.reminder.desktop:$stage/usr/share/applications/com.hhv.reminder.desktop" \
           "$deb/copyright:$stage/usr/share/doc/reminder/copyright"; do
  install -Dm644 "${src%%:*}" "${src#*:}"
  sed -i 's/\r$//' "${src#*:}"
done
for size in 16 22 24 32 36 48 64 96 128 256 512; do
  install -Dm644 "$here/icons/hicolor/${size}x${size}/apps/com.hhv.reminder.png" \
    "$stage/usr/share/icons/hicolor/${size}x${size}/apps/com.hhv.reminder.png"
done
doc="$stage/usr/share/doc/reminder"
python3 "$deb/third_party.py" | gzip -9n > "$doc/THIRD-PARTY-NOTICES.gz"
printf 'reminder (%s-%s) unstable; urgency=low\n\n  * Initial package.\n\n -- %s  %s\n' \
  "$version" "$revision" "$maintainer" "$(date -R)" | gzip -9n > "$doc/changelog.Debian.gz"
install -d "$stage/DEBIAN"
for script in postinst postrm; do
  install -m755 "$deb/$script" "$stage/DEBIAN/$script"
  sed -i 's/\r$//' "$stage/DEBIAN/$script"
done
(cd "$stage" && find . -type f ! -path './DEBIAN/*' -printf '%P\0' | LC_ALL=C sort -z \
  | xargs -0 md5sum) > "$stage/DEBIAN/md5sums"
cat > "$stage/DEBIAN/control" <<EOF
Package: reminder
Version: $version-$revision
Architecture: $arch
Maintainer: $maintainer
Installed-Size: $(du -sk "$stage" | cut -f1)
Depends: $depends
Recommends: mesa-vulkan-drivers
Section: x11
Priority: optional
Homepage: https://github.com/huangtaizia/Reminder
Description: $description
 Schedule reminders that open a full-screen pop-up when they are due, with
 a tray icon and an optional start with the desktop. Keeps the Electron
 version's state.json format under ~/.config/Reminder.
EOF

mkdir -p "$out"
pkg="$out/reminder_${version}-${revision}_${arch}.deb"
rm -f "$pkg"
fakeroot dpkg-deb --root-owner-group --build "$stage" "$pkg" >/dev/null

echo "$pkg ($(du -h "$pkg" | cut -f1))"
dpkg-deb --field "$pkg" Package Version Architecture Depends Recommends | sed 's/^/  /'
