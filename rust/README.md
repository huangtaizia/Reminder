# Reminder (Rust / egui rewrite)

Pure Rust desktop version of Reminder for Windows and Linux. It keeps the
Electron app's `state.json` data format:

- Windows: `%APPDATA%\Reminder\data\state.json`
- Linux: `$XDG_CONFIG_HOME/Reminder/data/state.json`
  (usually `~/.config/Reminder/data/state.json`)

## Build

### Windows

Requires Rust (MSVC toolchain) and Visual Studio Build Tools.

```powershell
cargo build --release
```

Executable: `target\release\reminder.exe`

### Linux

Requires Rust and the X11/Wayland development headers (Debian/Ubuntu names):

```sh
sudo apt install build-essential pkg-config libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev libvulkan-dev
cargo build --release
```

Executable: `target/release/reminder`

Install the binary together with its menu entry and icons (user prefix by
default; pass another prefix such as `/usr/local` as the second argument):

```sh
packaging/linux/install.sh                      # -> ~/.local
sudo packaging/linux/install.sh target/release/reminder /usr/local
```

Or build a `.deb`:

```sh
sudo apt install dpkg-dev binutils fakeroot
packaging/linux/build-deb.sh
```

This builds the release binary and packs it into
`target/dist/reminder_<version>-1_amd64.deb`: the binary in `/usr/bin`, the
menu entry, the hicolor icons, the licence files under
`/usr/share/doc/reminder` and the Debian control files. Install it with
`sudo apt install ./reminder_…_amd64.deb` (or `dpkg -i`). It depends on
`libc6` for the glibc it was linked against and on the libraries the app
loads at run time (X11, Wayland, EGL, Vulkan, fontconfig); Mesa's Vulkan
drivers are only a recommendation. `DEB_MAINTAINER` overrides the
Maintainer field (default: the author of the last commit).

A normal build needs the glibc of the machine that built it (Ubuntu 26.04:
2.43), so such a package does not install on older distributions. To link
against an older glibc, install [cargo-zigbuild] and a `zig` binary, put both
in `PATH` and build with:

```sh
packaging/linux/build-deb.sh --glibc 2.31   # Debian 11 / Ubuntu 20.04 and newer
```

Checked in WSL only: the package was unpacked and configured into a scratch
root with `dpkg --instdir` (no root there) and the binary from the package
ran the X11 and Wayland popup checks; a real `apt install` on a desktop is
still unverified (`PLAN_LINUX.md`).

[cargo-zigbuild]: https://github.com/rust-cross/cargo-zigbuild

- Fonts: Noto Sans is bundled (SIL OFL, licence in `assets/fonts/OFL.txt`) so
  Vietnamese text renders the same on every machine.
- Diagnostics: the lines the app prints about popups, monitors, the tray
  service and its window process are also appended to
  `~/.config/Reminder/diagnostic.log` (started again from the top at 256 KB),
  because the tray service and the popup helpers are started by other
  processes whose stderr is not visible. Delete the file any time.
- Tray: uses the StatusNotifierItem (D-Bus) protocol, so it needs a desktop
  environment that provides a tray host (KDE, Xfce, GNOME with an extension,
  ...). When no tray host is registered, the app keeps its window visible
  (`--minimized` has no effect), shows no tray icon and the close dialog only
  offers quitting.
- Desktop integration: the window reports `com.hhv.reminder` as its X11
  `WM_CLASS` class / Wayland app id, matching
  `packaging/linux/com.hhv.reminder.desktop` and the installed hicolor icons.
- Reminder popup on Linux:
  - **X11 session:** the popup is an override-redirect window that no window
    manager manages, so none can move, resize or make it the fullscreen window
    of a single monitor: it covers every monitor, stays on top, is created
    unshown and appears with its first frame painted, and keeps the keyboard
    and pointer (Alt+Tab / Alt+F4 / clicks on other windows do nothing) while
    the mouse can still move across all monitors. The card is centred on the
    primary monitor. Close it with Esc or ✕. A compositor is needed for the
    dimmed backdrop; without one the backdrop is plain black.
  - **Wayland session:** the popup is shown by one fullscreen borderless
    helper process per monitor (started by the tray service when a popup
    fires; a compositor may stop delivering frames to a window that is covered
    or minimized, so the popup cannot be painted from the main window's
    process). The primary monitor (the one GNOME reports as primary, otherwise
    the first output) draws the card and the dimmed backdrop; the other
    monitors only dim, so no monitor stays clickable. On GNOME the card's
    helper is a window as large as its monitor instead of a fullscreen one
    (the Wayland protocol makes compositors paint black under a fullscreen
    window that is not opaque); its pointer is confined to that window, and
    the other monitors are covered by fullscreen windows, which are black
    there for that reason. GNOME's top bar stays above the popup, and the
    helper for a second monitor cannot be placed there. The card's window is
    transparent (25 % of the windows beneath shows through the dim);
    the card is shown at its final size from its first frame and only fades
    in. Every helper asks the
    compositor, through `zwp_keyboard_shortcuts_inhibit_v1`, to ignore its own
    keyboard shortcuts while that helper has focus, so Alt+Tab and the other
    compositor shortcuts are delivered to the popup instead of switching
    windows. GNOME asks "Allow inhibiting shortcuts" once per app and
    remembers the answer for `com.hhv.reminder.desktop` (so the package's
    `.desktop` file must be installed); if the compositor lacks the protocol
    or the user denies it, the popup still works and only the shortcuts stay
    with the compositor. Helpers close with Esc, ✕ or after their display
    time.
  - **Wayland hide-to-tray:** the app keeps a windowless tray service process
    owning the tray icon, scheduler and popups, while the window is a separate
    process. "Chạy dưới khay hệ thống" and a minimized start (`--autostart`
    with "Khởi động thu nhỏ") close the window process, so the dock/taskbar no
    longer shows its icon or "running" dot; the tray menu's "Mở Reminder"
    opens a new window process (or shows the existing one) and "Thoát" stops
    both. On X11, and on Wayland without a tray host, the single-window
    behaviour is unchanged.
  - The countdown and the progress bar count from the moment the popup window
    is on screen, not from when the reminder fired, so both start full even if
    the window takes a moment to appear; the bar spans the whole width inside
    the card's border.
  - The popup window repaints only as often as its countdown, clock and
    progress bar need (full rate during its short intro, then a few frames per
    second), so it does not keep a CPU core or a software renderer busy for
    its whole display time.
  - Verified so far only on headless servers: X11 with openbox, metacity and
    xfwm4, and Wayland with weston (one and two outputs), sway (two outputs,
    shortcut inhibitor) and a fake StatusNotifierItem host (tray service
    split); see `PLAN_LINUX.md` for what is still unverified.
- Updates: the Linux build never offers the Windows portable `.exe`. The
  version check (click the version in the sidebar, or "Kiểm tra cập nhật")
  still reports a newer release, and the dialog then links to the release page
  (`releaseUrl` in a custom manifest, otherwise the GitHub releases page);
  update with your package manager or a manual download. There is no
  self-update on Linux. Without a tray host the "Khởi động thu nhỏ" setting is
  disabled (there is nothing to hide the window into).
- Links open through `xdg-open` (then `gio`/`gnome-open`/`kde-open` as
  fallbacks); under WSL the Windows default handler is used instead.

## Supported arguments

- `--minimized` — start hidden in the system tray (needs a tray host on Linux).
- `--autostart` — launch path used by the autostart entry (Windows Run key or
  Linux `~/.config/autostart/com.hhv.reminder.desktop`); starts hidden when
  `startMinimized` is enabled.

## Features

- Reminder list with enable/pause, master toggle, edit and delete.
- Repeat reminders (interval, fixed time window, weekdays) and one-time reminders.
- Fullscreen reminder popup with icon, message, live clock, countdown progress
  and queued reminders. It closes only with Esc, the ✕ button in the popup, or
  when its display time runs out.
- System tray icon with show/toggle/quit actions, close-to-tray dialog.
- Run-on-startup integration (Windows Run key / XDG autostart), dark theme,
  update check modal, cache clear, and a reset action behind a confirmation
  dialog.
