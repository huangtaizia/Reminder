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

- Fonts: Noto Sans is bundled (SIL OFL, licence in `assets/fonts/OFL.txt`) so
  Vietnamese text renders the same on every machine.
- Tray: uses the StatusNotifierItem (D-Bus) protocol and needs a desktop
  environment that provides a tray host.
- The reminder popup overlay, tray and packaging for Linux are still being
  ported; see `PLAN_LINUX.md` for the status of each phase.

## Supported arguments

- `--minimized` — start hidden in the system tray.
- `--autostart` — launch path used by the autostart entry (Windows Run key or
  Linux `~/.config/autostart/com.hhv.reminder.desktop`); starts hidden when
  `startMinimized` is enabled.

## Features

- Reminder list with enable/pause, master toggle, edit and delete.
- Repeat reminders (interval, fixed time window, weekdays) and one-time reminders.
- Fullscreen reminder popup with icon, message, live clock, countdown progress,
  auto-close, Esc/click close and queued reminders.
- System tray icon with show/toggle/quit actions, close-to-tray dialog.
- Run-on-startup integration (Windows Run key / XDG autostart), dark theme,
  update check modal, cache clear and reset actions.
