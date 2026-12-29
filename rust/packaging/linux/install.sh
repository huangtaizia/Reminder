#!/usr/bin/env bash
# Installs the Linux build into a prefix: binary, .desktop entry and
# hicolor icons. Installs for the current user by default; pass
# /usr/local (as root) for a system-wide install.
#
#   packaging/linux/install.sh [path/to/reminder] [prefix]
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
bin="${1:-$here/../../target/release/reminder}"
prefix="${2:-$HOME/.local}"

if [ ! -x "$bin" ]; then
  echo "reminder binary not found or not executable: $bin" >&2
  echo "build it first: cargo build --release" >&2
  exit 1
fi

install -Dm755 "$bin" "$prefix/bin/reminder"

for size in 16 22 24 32 36 48 64 96 128 256 512; do
  install -Dm644 "$here/icons/hicolor/${size}x${size}/apps/com.hhv.reminder.png" \
    "$prefix/share/icons/hicolor/${size}x${size}/apps/com.hhv.reminder.png"
done

# Exec must point at the installed binary. Quote it for the Desktop Entry
# spec: inside double quotes only ` " $ and backslash are escaped.
exec_escaped="$(printf '%s' "$prefix/bin/reminder" | sed -e 's/[\\`"$]/\\&/g')"
desktop="$prefix/share/applications/com.hhv.reminder.desktop"
install -d "$prefix/share/applications"
while IFS= read -r line; do
  if [ "$line" = "Exec=reminder" ]; then
    printf 'Exec="%s"\n' "$exec_escaped"
  else
    printf '%s\n' "$line"
  fi
done < "$here/com.hhv.reminder.desktop" > "$desktop"
chmod 644 "$desktop"

# Best effort: refresh caches when the tools exist.
gtk-update-icon-cache -f -t "$prefix/share/icons/hicolor" >/dev/null 2>&1 || true
update-desktop-database "$prefix/share/applications" >/dev/null 2>&1 || true
echo "Installed $prefix/bin/reminder, $desktop and hicolor icons"
